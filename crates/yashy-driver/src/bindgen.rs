//! `yashyc bindgen`: C header to Yashy declarations, via clang's AST.
//!
//! The header is parsed by clang itself (`-Xclang -ast-dump=json`), so the
//! input is the same declaration stream a C compiler sees, not a regex
//! over text. What maps cleanly is emitted: `repr(C)` structs, typedef
//! substitution at use sites, enum constants as accessor functions, and
//! `unsafe fn` declarations. What does not map (bitfields, anonymous members,
//! unions, macros, `static inline` bodies, function pointers) is named in the
//! output's `skipped` list rather than guessed at. `--verify` compiles a C
//! probe and a Yashy probe printing `sizeof`/`alignof`/`offsetof` for every
//! emitted struct and requires the two answers to agree field by field.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Knobs for one bindgen run.
#[derive(Clone, Debug, Default)]
pub struct BindgenOptions {
    pub include: Vec<PathBuf>,
    pub defines: Vec<String>,
    /// When non-empty, only these function/struct names are emitted.
    pub allowlist: Vec<String>,
    pub target: String,
    /// Library/object the generated `extern` block links, when named.
    pub link: Option<String>,
}

/// The generated bindings plus what was skipped, with reasons.
#[derive(Clone, Debug)]
pub struct Bindings {
    pub text: String,
    pub skipped: Vec<String>,
    pub structs: Vec<StructInfo>,
}

/// One emitted struct and its field names, for layout verification.
#[derive(Clone, Debug)]
pub struct StructInfo {
    pub name: String,
    pub fields: Vec<String>,
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
enum JVal {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<JVal>),
    Obj(Vec<(String, JVal)>),
}

impl JVal {
    fn get(&self, key: &str) -> Option<&JVal> {
        match self {
            JVal::Obj(fields) => fields.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    fn as_str(&self) -> Option<&str> {
        match self {
            JVal::Str(s) => Some(s),
            _ => None,
        }
    }
    fn as_arr(&self) -> Option<&Vec<JVal>> {
        match self {
            JVal::Arr(a) => Some(a),
            _ => None,
        }
    }
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn parse(text: &'a str) -> Result<JVal, String> {
        let mut parser = JsonParser {
            bytes: text.as_bytes(),
            pos: 0,
        };
        let value = parser.value()?;
        Ok(value)
    }

    fn ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn value(&mut self) -> Result<JVal, String> {
        self.ws();
        match self.bytes.get(self.pos).copied() {
            Some(b'{') => {
                self.pos += 1;
                let mut fields = Vec::new();
                loop {
                    self.ws();
                    if self.bytes.get(self.pos) == Some(&b'}') {
                        self.pos += 1;
                        return Ok(JVal::Obj(fields));
                    }
                    let key = match self.value()? {
                        JVal::Str(s) => s,
                        _ => return Err("object key is not a string".to_string()),
                    };
                    self.ws();
                    if self.bytes.get(self.pos) != Some(&b':') {
                        return Err("expected ':' in object".to_string());
                    }
                    self.pos += 1;
                    let value = self.value()?;
                    fields.push((key, value));
                    self.ws();
                    match self.bytes.get(self.pos) {
                        Some(b',') => self.pos += 1,
                        Some(b'}') => {
                            self.pos += 1;
                            return Ok(JVal::Obj(fields));
                        }
                        other => return Err(format!("expected ',' or '}}', found {other:?}")),
                    }
                }
            }
            Some(b'[') => {
                self.pos += 1;
                let mut items = Vec::new();
                loop {
                    self.ws();
                    if self.bytes.get(self.pos) == Some(&b']') {
                        self.pos += 1;
                        return Ok(JVal::Arr(items));
                    }
                    items.push(self.value()?);
                    self.ws();
                    match self.bytes.get(self.pos) {
                        Some(b',') => self.pos += 1,
                        Some(b']') => {
                            self.pos += 1;
                            return Ok(JVal::Arr(items));
                        }
                        other => return Err(format!("expected ',' or ']', found {other:?}")),
                    }
                }
            }
            Some(b'"') => Ok(JVal::Str(self.string()?)),
            Some(b't') => {
                self.literal("true")?;
                Ok(JVal::Bool(true))
            }
            Some(b'f') => {
                self.literal("false")?;
                Ok(JVal::Bool(false))
            }
            Some(b'n') => {
                self.literal("null")?;
                Ok(JVal::Null)
            }
            Some(_) => {
                let start = self.pos;
                while self.pos < self.bytes.len()
                    && matches!(self.bytes[self.pos], b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E')
                {
                    self.pos += 1;
                }
                let text = std::str::from_utf8(&self.bytes[start..self.pos])
                    .map_err(|_| "bad number".to_string())?;
                text.parse::<f64>()
                    .map(JVal::Num)
                    .map_err(|_| format!("bad number `{text}`"))
            }
            None => Err("unexpected end of JSON".to_string()),
        }
    }

    fn literal(&mut self, expected: &str) -> Result<(), String> {
        if self.bytes[self.pos..].starts_with(expected.as_bytes()) {
            self.pos += expected.len();
            Ok(())
        } else {
            Err(format!("expected `{expected}`"))
        }
    }

    fn string(&mut self) -> Result<String, String> {
        self.pos += 1; // opening quote
        let mut out = String::new();
        loop {
            let byte = *self
                .bytes
                .get(self.pos)
                .ok_or_else(|| "unterminated string".to_string())?;
            self.pos += 1;
            match byte {
                b'"' => return Ok(out),
                b'\\' => {
                    let esc = *self
                        .bytes
                        .get(self.pos)
                        .ok_or_else(|| "unterminated escape".to_string())?;
                    self.pos += 1;
                    match esc {
                        b'n' => out.push('\n'),
                        b't' => out.push('\t'),
                        b'r' => out.push('\r'),
                        b'/' => out.push('/'),
                        b'\\' => out.push('\\'),
                        b'"' => out.push('"'),
                        b'u' => {
                            let hex = self
                                .bytes
                                .get(self.pos..self.pos + 4)
                                .ok_or_else(|| "bad \\u escape".to_string())?;
                            let hex = std::str::from_utf8(hex).map_err(|_| "bad \\u".to_string())?;
                            let code = u32::from_str_radix(hex, 16)
                                .map_err(|_| "bad \\u escape".to_string())?;
                            self.pos += 4;
                            out.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                        }
                        other => return Err(format!("bad escape \\{}", other as char)),
                    }
                }
                _ => {
                    // Copy the whole UTF-8 sequence starting at this byte.
                    let rest = &self.bytes[self.pos - 1..];
                    let ch_len = utf8_len(rest[0]);
                    let end = ch_len.min(rest.len());
                    out.push_str(
                        std::str::from_utf8(&rest[..end]).map_err(|_| "bad utf8".to_string())?,
                    );
                    self.pos += end - 1;
                }
            }
        }
    }
}

fn utf8_len(first: u8) -> usize {
    if first < 0x80 {
        1
    } else if first >= 0xF0 {
        4
    } else if first >= 0xE0 {
        3
    } else {
        2
    }
}

fn kind_of(decl: &JVal) -> Option<&str> {
    decl.get("kind").and_then(|v| v.as_str())
}

fn name_of(decl: &JVal) -> Option<String> {
    decl.get("name").and_then(|v| v.as_str()).map(str::to_string)
}

fn qual_type(decl: &JVal) -> Option<String> {
    decl.get("type")
        .and_then(|t| t.get("qualType"))
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

fn inner_of(decl: &JVal) -> &[JVal] {
    decl.get("inner")
        .and_then(|v| v.as_arr())
        .map(|a| a.as_slice())
        .unwrap_or(&[])
}

/// Whether a declaration's location is in `header` (by file name), when
/// the dump carries file information at all.
fn in_header(decl: &JVal, header_name: &str) -> bool {
    let loc = decl.get("loc");
    let file = loc
        .and_then(|l| l.get("file"))
        .and_then(|v| v.as_str())
        .or_else(|| {
            loc.and_then(|l| l.get("expansionLoc"))
                .and_then(|l| l.get("file"))
                .and_then(|v| v.as_str())
        });
    match file {
        Some(path) => Path::new(path)
            .file_name()
            .map(|name| name.to_string_lossy() == header_name)
            .unwrap_or(false),
        None => true,
    }
}

/// Map a C type spelling to Yashy. `in_field` keeps arrays as `[T; N]`
/// (parameter arrays decay to pointers instead).
fn map_type(
    qual: &str,
    windows_long: bool,
    in_field: bool,
    typedefs: &std::collections::HashMap<String, String>,
) -> Result<String, String> {
    let qual = qual.trim();
    // Function pointer: `ret (*)(params)` or `ret (*name)(params)`.
    if qual.contains("(*") {
        return Err(format!(
            "function pointer `{qual}` needs a bare-pointer trampoline decision"
        ));
    }
    // Array suffix.
    if qual.ends_with(']') {
        if let Some(open) = qual.rfind('[') {
            let base = qual[..open].trim();
            let len_text = &qual[open + 1..qual.len() - 1];
            let elem = map_type(base, windows_long, false, typedefs)?;
            if in_field {
                let len: usize = len_text
                    .trim()
                    .parse()
                    .map_err(|_| format!("array length `{len_text}` is not a literal"))?;
                return Ok(format!("[{elem}; {len}]"));
            }
            return Ok(format!("*mut {elem}"));
        }
    }
    // Pointer.
    if let Some(base) = qual.strip_suffix('*') {
        let base = base.trim();
        let (is_const, base) = match base.strip_prefix("const ") {
            Some(rest) => (true, rest.trim()),
            None => (false, base),
        };
        let inner = if base == "void" {
            "u8".to_string()
        } else {
            map_type(base, windows_long, false, typedefs)?
        };
        return Ok(format!("*{} {}", if is_const { "const" } else { "mut" }, inner));
    }
    let stripped = qual.strip_prefix("const ").unwrap_or(qual).trim();
    let scalar = match stripped {
        "void" => "void",
        "bool" | "_Bool" => "bool",
        "char" | "signed char" => "i8",
        "unsigned char" => "u8",
        "short" | "short int" | "signed short" => "i16",
        "unsigned short" | "unsigned short int" => "u16",
        "int" | "signed int" | "signed" => "i32",
        "unsigned int" | "unsigned" => "u32",
        "long" | "long int" | "signed long" => {
            return Ok(if windows_long { "i32".to_string() } else { "i64".to_string() });
        }
        "unsigned long" | "unsigned long int" => {
            return Ok(if windows_long { "u32".to_string() } else { "u64".to_string() });
        }
        "long long" | "long long int" | "signed long long" => "i64",
        "unsigned long long" | "unsigned long long int" => "u64",
        "float" => "f32",
        "double" => "float",
        "size_t" => "usize",
        "ssize_t" | "ptrdiff_t" | "intptr_t" => "isize",
        "uintptr_t" => "usize",
        "int8_t" => "i8",
        "uint8_t" => "u8",
        "int16_t" => "i16",
        "uint16_t" => "u16",
        "int32_t" => "i32",
        "uint32_t" => "u32",
        "int64_t" => "i64",
        "uint64_t" => "u64",
        _ => "",
    };
    if !scalar.is_empty() {
        return Ok(scalar.to_string());
    }
    for prefix in ["struct ", "union ", "enum "] {
        if let Some(rest) = stripped.strip_prefix(prefix) {
            return Ok(rest.trim().to_string());
        }
    }
    if stripped
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_')
        && stripped
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
    {
        // A typedef from this header substitutes at the use site: the
        // underlying C spelling is legal in an extern declaration and
        // in a repr(C) field, but not in a free-standing type alias.
        if let Some(underlying) = typedefs.get(stripped) {
            if underlying != stripped {
                return map_type(underlying, windows_long, in_field, typedefs);
            }
        }
        return Ok(stripped.to_string());
    }
    Err(format!("unsupported C type `{qual}`"))
}

fn split_top_level(text: &str, sep: char) -> Vec<String> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    for (index, ch) in text.char_indices() {
        match ch {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            c if c == sep && depth == 0 => {
                parts.push(text[start..index].to_string());
                start = index + ch.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(text[start..].to_string());
    parts
}

/// Split a function type `ret (params)` into (ret, params).
fn split_function_type(qual: &str) -> Option<(String, String)> {
    let open = qual.find(" (")?;
    let params = qual[open + 1..].trim();
    if !params.starts_with('(') || !params.ends_with(')') {
        return None;
    }
    Some((
        qual[..open].trim().to_string(),
        params[1..params.len() - 1].to_string(),
    ))
}

fn enum_value(decl: &JVal, previous: Option<i64>) -> Option<i64> {
    // EnumConstantDecl may carry inner ConstantExpr -> IntegerLiteral,
    // possibly under a unary minus.
    fn find_int(node: &JVal, negated: bool) -> Option<i64> {
        if kind_of(node) == Some("IntegerLiteral") {
            let text = node.get("value")?.as_str()?;
            let parsed: i64 = text.parse().ok()?;
            return Some(if negated { -parsed } else { parsed });
        }
        if kind_of(node) == Some("UnaryOperator") {
            let op = node.get("opcode").and_then(|v| v.as_str()).unwrap_or("");
            return inner_of(node)
                .first()
                .and_then(|inner| find_int(inner, negated ^ (op == "-")));
        }
        inner_of(node).iter().find_map(|inner| find_int(inner, negated))
    }
    for inner in inner_of(decl) {
        if let Some(value) = find_int(inner, false) {
            return Some(value);
        }
    }
    previous.map(|value| value + 1)
}

/// Run clang over the header and render the bindings.
pub fn bindgen(
    header: &Path,
    options: &BindgenOptions,
    clang: &Path,
) -> Result<Bindings, String> {
    let target = if options.target.is_empty() {
        yashy_codegen::host_target_triple().to_string()
    } else {
        options.target.clone()
    };
    let windows_long = target.contains("windows");
    let mut command = Command::new(clang);
    command
        .arg(&format!("--target={target}"))
        .arg("-Xclang")
        .arg("-ast-dump=json")
        .arg("-fsyntax-only");
    for dir in &options.include {
        command.arg(format!("-I{}", dir.display()));
    }
    for define in &options.defines {
        command.arg(format!("-D{define}"));
    }
    command.arg(header);
    let output = command
        .output()
        .map_err(|error| format!("cannot run {}: {error}", clang.display()))?;
    if !output.status.success() {
        return Err(format!(
            "clang could not parse {}:\n{}",
            header.display(),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let text = String::from_utf8(output.stdout).map_err(|_| "clang AST is not UTF-8".to_string())?;
    let root = JsonParser::parse(&text)?;
    let header_name = header
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let allow: BTreeSet<&str> = options.allowlist.iter().map(|s| s.as_str()).collect();

    // Typedef substitutions, collected before the main walk so uses
    // above their declaration in the header still resolve.
    let mut typedef_map: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for decl in inner_of(&root) {
        if kind_of(decl) == Some("TypedefDecl") && in_header(decl, &header_name) {
            if let (Some(name), Some(qual)) = (name_of(decl), qual_type(decl)) {
                if !name.starts_with("__") {
                    typedef_map.entry(name).or_insert(qual);
                }
            }
        }
    }
    let mut consts: Vec<String> = Vec::new();
    let mut structs: Vec<StructInfo> = Vec::new();
    let mut functions: Vec<String> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();

    for decl in inner_of(&root) {
        if !in_header(decl, &header_name) {
            continue;
        }
        match kind_of(decl) {
            // A typedef was collected in the pre-pass and substitutes at
            // its use sites; it emits nothing on its own.
            Some("EnumDecl") => {
                let Some(name) = name_of(decl) else { continue };
                if inner_of(decl).is_empty() {
                    continue;
                }
                let mut previous: Option<i64> = None;
                for enumerator in inner_of(decl) {
                    if kind_of(enumerator) != Some("EnumConstantDecl") {
                        continue;
                    }
                    let Some(const_name) = name_of(enumerator) else {
                        continue;
                    };
                    let value = enum_value(enumerator, previous);
                    previous = value;
                    match value {
                        // Yashy has no top-level const item, so an enum
                        // value is a zero-argument accessor function.
                        Some(v) => consts.push(format!(
                            "pub fn {const_name}() -> int {{\n    return {v};\n}}"
                        )),
                        None => skipped.push(format!(
                            "enum {name}::{const_name}: no readable integer value"
                        )),
                    }
                }
            }
            Some("RecordDecl") => {
                let Some(name) = name_of(decl) else { continue };
                if !allow.is_empty() && !allow.contains(name.as_str()) {
                    continue;
                }
                let is_union = decl
                    .get("tagUsed")
                    .and_then(|v| v.as_str())
                    .is_some_and(|tag| tag.contains("union"));
                if is_union {
                    skipped.push(format!("union {name}: unions are not emitted"));
                    continue;
                }
                let fields_decl = inner_of(decl)
                    .iter()
                    .filter(|inner| kind_of(inner) == Some("FieldDecl"))
                    .collect::<Vec<_>>();
                if fields_decl.is_empty() {
                    continue; // forward declaration: opaque, nothing to emit
                }
                let mut fields: Vec<(String, String)> = Vec::new();
                let mut skip_reason: Option<String> = None;
                for field in &fields_decl {
                    let Some(field_name) = name_of(field) else {
                        skip_reason = Some("anonymous member".to_string());
                        break;
                    };
                    if field.get("isBitfield").is_some()
                        || field.get("bitWidth").is_some()
                    {
                        skip_reason = Some(format!("bitfield `{field_name}`"));
                        break;
                    }
                    let Some(qual) = qual_type(field) else {
                        skip_reason = Some(format!("field `{field_name}` has no type"));
                        break;
                    };
                    match map_type(&qual, windows_long, true, &typedef_map) {
                        Ok(mapped) => fields.push((field_name, mapped)),
                        Err(reason) => {
                            skip_reason = Some(format!("field `{field_name}`: {reason}"));
                            break;
                        }
                    }
                }
                match skip_reason {
                    Some(reason) => skipped.push(format!("struct {name}: {reason}")),
                    None => {
                        let body = fields
                            .iter()
                            .map(|(field_name, ty)| format!("    pub {field_name}: {ty},"))
                            .collect::<Vec<_>>()
                            .join("\n");
                        structs.push(StructInfo {
                            name: name.clone(),
                            fields: fields.iter().map(|(n, _)| n.clone()).collect(),
                        });
                        functions.push(format!("repr(C)\npub struct {name} {{\n{body}\n}}"));
                    }
                }
            }
            Some("FunctionDecl") => {
                let Some(name) = name_of(decl) else { continue };
                if !allow.is_empty() && !allow.contains(name.as_str()) {
                    continue;
                }
                if inner_of(decl)
                    .iter()
                    .any(|inner| kind_of(inner) == Some("CompoundStmt"))
                {
                    skipped.push(format!("function {name}: defined in the header"));
                    continue;
                }
                let Some(qual) = qual_type(decl) else { continue };
                let Some((ret_text, params_text)) = split_function_type(&qual) else {
                    skipped.push(format!("function {name}: unparseable signature `{qual}`"));
                    continue;
                };
                let variadic = params_text.split(',').any(|part| part.trim() == "...");
                let mut params: Vec<String> = Vec::new();
                let mut failure: Option<String> = None;
                for part in split_top_level(&params_text, ',') {
                    let part = part.trim();
                    if part.is_empty() || part == "void" || part == "..." {
                        continue;
                    }
                    // Split a trailing identifier off the type spelling:
                    // `struct Point *p` parameter names come from the
                    // ParmVarDecls, whose order matches this list.
                    match map_type(part, windows_long, false, &typedef_map) {
                        Ok(mapped) => params.push(mapped),
                        Err(reason) => {
                            failure = Some(reason);
                            break;
                        }
                    }
                }
                // Prefer the named parameters from the AST when counts line up.
                let named: Vec<&JVal> = inner_of(decl)
                    .iter()
                    .filter(|inner| kind_of(inner) == Some("ParmVarDecl"))
                    .collect();
                if failure.is_none() && named.len() == params.len() {
                    let mut renamed = Vec::new();
                    for (index, decl_param) in named.iter().enumerate() {
                        let pname = name_of(decl_param)
                            .filter(|n| !n.is_empty())
                            .unwrap_or_else(|| format!("arg{index}"));
                        renamed.push(format!("{} {}", params[index], pname));
                    }
                    params = renamed;
                } else {
                    params = params
                        .into_iter()
                        .enumerate()
                        .map(|(index, ty)| format!("{ty} arg{index}"))
                        .collect();
                }
                if let Some(reason) = failure {
                    skipped.push(format!("function {name}: {reason}"));
                    continue;
                }
                let ret = match map_type(&ret_text, windows_long, false, &typedef_map) {
                    Ok(mapped) => mapped,
                    Err(reason) => {
                        skipped.push(format!("function {name}: return: {reason}"));
                        continue;
                    }
                };
                if variadic {
                    params.push("...".to_string());
                }
                functions.push(format!(
                    "    unsafe fn {name}({}) -> {ret};",
                    params.join(", ")
                ));
            }
            Some("VarDecl") => {
                let Some(name) = name_of(decl) else { continue };
                if !allow.is_empty() && !allow.contains(name.as_str()) {
                    continue;
                }
                let Some(qual) = qual_type(decl) else { continue };
                let Ok(mapped) = map_type(&qual, windows_long, false, &typedef_map) else {
                    continue;
                };
                if mapped != "i32" && mapped != "i64" && mapped != "u32" && mapped != "u64" {
                    continue;
                }
                let value = inner_of(decl).iter().find_map(|inner| {
                    if kind_of(inner) == Some("IntegerLiteral") {
                        inner.get("value").and_then(|v| v.as_str()).map(str::to_string)
                    } else {
                        None
                    }
                });
                match value {
                    Some(value) => consts.push(format!(
                        "pub fn {name}() -> int {{\n    return {value};\n}}"
                    )),
                    None => skipped.push(format!("variable {name}: no literal initializer")),
                }
            }
            _ => {}
        }
    }

    let mut out = String::new();
    out.push_str(&format!(
        "// Generated by `yashyc bindgen` from {} (target {target}). Do not edit.\n\n",
        header.display()
    ));
    for line in &consts {
        out.push_str(line);
        out.push('\n');
    }
    if !consts.is_empty() {
        out.push('\n');
    }
    for block in &structs_blocks(&functions) {
        out.push_str(block);
        out.push('\n');
    }
    match &options.link {
        Some(link) => {
            let escaped = link.replace('\\', "\\\\").replace('"', "\\\"");
            out.push_str(&format!("extern \"C\" link \"{escaped}\" {{\n"));
        }
        None => out.push_str("extern \"C\" {\n"),
    }
    for line in &functions {
        if line.starts_with("    unsafe fn") {
            out.push_str(line);
            out.push('\n');
        }
    }
    out.push_str("}\n");
    if !skipped.is_empty() {
        out.push_str("\n// Skipped by bindgen:\n");
        for reason in &skipped {
            out.push_str(&format!("//   {reason}\n"));
        }
    }

    Ok(Bindings {
        text: out,
        skipped,
        structs,
    })
}

/// Struct blocks were pushed into the function list in declaration order,
/// mixed with `unsafe fn` lines; recover just the struct blocks.
fn structs_blocks(functions: &[String]) -> Vec<String> {
    functions
        .iter()
        .filter(|line| line.starts_with("repr(C)"))
        .cloned()
        .collect()
}

/// Compile a C probe and a Yashy probe printing sizeof/alignof/offsetof
/// for every emitted struct; the two must agree exactly.
pub fn verify_layout(
    header: &Path,
    bindings: &Bindings,
    options: &BindgenOptions,
    clang: &Path,
    workdir: &Path,
) -> Result<String, String> {
    if bindings.structs.is_empty() {
        return Ok("no structs to verify".to_string());
    }
    let target = if options.target.is_empty() {
        yashy_codegen::host_target_triple().to_string()
    } else {
        options.target.clone()
    };
    // C probe.
    let mut c_source = String::from("#include <stddef.h>\n#include <stdio.h>\n");
    c_source.push_str(&format!("#include \"{}\"\n", header.display()));
    c_source.push_str("int main(void) {\n");
    for strukt in &bindings.structs {
        c_source.push_str(&format!(
            "    printf(\"%zu %zu\", sizeof(struct {}), _Alignof(struct {}));\n",
            strukt.name, strukt.name
        ));
        for field in &strukt.fields {
            c_source.push_str(&format!(
                "    printf(\" %zu\", offsetof(struct {}, {}));\n",
                strukt.name, field
            ));
        }
        c_source.push_str("    putchar('\\n');\n");
    }
    c_source.push_str("    return 0;\n}\n");
    let probe_c = workdir.join("bindgen-probe.c");
    std::fs::write(&probe_c, &c_source)
        .map_err(|error| format!("cannot write the C probe: {error}"))?;
    let probe_exe = workdir.join("bindgen-probe");
    let mut compile = Command::new(clang);
    compile
        .arg(format!("--target={target}"))
        .arg(&probe_c)
        .arg("-o")
        .arg(&probe_exe);
    for dir in &options.include {
        compile.arg(format!("-I{}", dir.display()));
    }
    let compiled = compile
        .output()
        .map_err(|error| format!("cannot run {clang:?}: {error}"))?;
    if !compiled.status.success() {
        return Err(format!(
            "the C layout probe does not compile:\n{}",
            String::from_utf8_lossy(&compiled.stderr)
        ));
    }
    let c_run = Command::new(&probe_exe)
        .output()
        .map_err(|error| format!("cannot run the C probe: {error}"))?;
    let c_answer = String::from_utf8_lossy(&c_run.stdout).replace("\r\n", "\n");

    // Yashy probe: a sizes function appended to a copy of the bindings.
    // The copy drops any link clause: the probe needs only the struct
    // layouts, and the library it names lives beside the real bindings.
    let mut yashy_source = bindings.text.clone();
    if let Some(at) = yashy_source.find("extern \"C\" link \"") {
        if let Some(end) = yashy_source[at..].find(" {") {
            yashy_source.replace_range(at..at + end + 2, "extern \"C\" {");
        }
    }
    yashy_source.push_str("\npub fn __bindgen_sizes() -> string {\n    let text = \"\";\n");
    for strukt in &bindings.structs {
        yashy_source.push_str(&format!(
            "    text = text + str_from_i64(sizeof({})) + \" \" + str_from_i64(alignof({}));\n",
            strukt.name, strukt.name
        ));
        for field in &strukt.fields {
            yashy_source.push_str(&format!(
                "    text = text + \" \" + str_from_i64(offsetof({}, {}));\n",
                strukt.name, field
            ));
        }
        yashy_source.push_str("    text = text + \"\\n\";\n");
    }
    yashy_source.push_str("    return text;\n}\n");
    yashy_source.push_str(
        "\nfn main() {\n    print(__bindgen_sizes());\n}\n",
    );
    let probe_ya = workdir.join("bindgen-probe.ya");
    std::fs::write(&probe_ya, &yashy_source)
        .map_err(|error| format!("cannot write the Yashy probe: {error}"))?;
    let yashy_exe = workdir.join("bindgen-probe-ya");
    let toolchain = crate::toolchain::detect().map_err(|message| message)?;
    let built = crate::pipeline::compile_to_binary(
        &yashy_source,
        "bindgen-probe.ya",
        &yashy_exe,
        &toolchain,
        crate::pipeline::BuildOptions {
            target: if options.target.is_empty() {
                yashy_codegen::host_target_triple()
            } else {
                Box::leak(options.target.clone().into_boxed_str())
            },
            ..Default::default()
        },
    );
    if let Err(diags) = built {
        return Err(format!(
            "the Yashy layout probe does not build: {diags:?}"
        ));
    }
    let yashy_run = Command::new(&yashy_exe)
        .output()
        .map_err(|error| format!("cannot run the Yashy probe: {error}"))?;
    let yashy_answer = String::from_utf8_lossy(&yashy_run.stdout).replace("\r\n", "\n");
    if yashy_answer.trim_end() != c_answer.trim_end() {
        return Err(format!(
            "layout mismatch\nC:\n{c_answer}Yashy:\n{yashy_answer}"
        ));
    }
    Ok(format!(
        "layout verified for {} struct(s)",
        bindings.structs.len()
    ))
}
