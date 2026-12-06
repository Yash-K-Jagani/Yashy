//! C header generation from the compiler's typed model.
//!
//! A header is not prose: it is rendered from the same checked functions the
//! backend emits, so a signature change moves both together. Only
//! C-representable signatures are exported; a function with an aggregate or
//! generic parameter stays internal and is named in the excluded list rather
//! than guessed at.
//!
//! The symbols match `yashy_codegen::ir::fn_symbol`: a plain name keeps its
//! spelling, and a method's qualified name cannot be a C identifier, so only
//! top-level functions are candidates.

use std::collections::BTreeSet;

use yashy_codegen::ir::fn_symbol;
use yashy_hir::hir::{HirFn, HirItem, HirProgram};
use yashy_sema::ty::TypeKind;

/// One exported function and its rendered declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Export {
    pub yashy_name: String,
    pub symbol: String,
    pub declaration: String,
    pub ownership: String,
    /// The parameters in declaration order, typed for a host generator.
    pub params: Vec<(String, CType)>,
    /// The result type a host generator must declare.
    pub ret: CType,
}

/// The C-representable types the header and the host bridges share.
///
/// The enum is the closed set [`c_param`] and [`c_return`] accept: adding a
/// variant here is adding a type the ABI promises, so a host generator can
/// switch on it exhaustively.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CType {
    Int,
    Bool,
    Double,
    Str,
    Ptr,
    Void,
}

/// The typed parameter for a type, or `None` when it has no C spelling.
pub fn c_type_param(ty: &TypeKind) -> Option<CType> {
    match ty {
        TypeKind::I64 => Some(CType::Int),
        TypeKind::Bool => Some(CType::Bool),
        TypeKind::F64 => Some(CType::Double),
        TypeKind::Str => Some(CType::Str),
        TypeKind::Ptr(_) | TypeKind::CPtr(_) => Some(CType::Ptr),
        TypeKind::Unit => Some(CType::Void),
        _ => None,
    }
}

/// The typed result for a type, or `None` when it has no C spelling.
pub fn c_type_return(ty: &TypeKind) -> Option<CType> {
    match ty {
        TypeKind::I64 => Some(CType::Int),
        TypeKind::Bool => Some(CType::Bool),
        TypeKind::F64 => Some(CType::Double),
        TypeKind::Str => Some(CType::Str),
        TypeKind::Ptr(_) | TypeKind::CPtr(_) => Some(CType::Ptr),
        TypeKind::Unit => Some(CType::Void),
        _ => None,
    }
}

/// Whether a type crosses a C boundary without a hidden layout promise.
///
/// A parameter and a result have opposite ownership: the caller keeps a string
/// it passes in, and owns a string it gets back. One table for both directions
/// would put the wrong sentence in the header, so the two are separate.
fn c_param(ty: &TypeKind) -> Option<(&'static str, &'static str)> {
    match ty {
        TypeKind::I64 => Some(("int64_t", "owned value")),
        // A `bool` is one byte in the emitted `i1`. Spelling it `int` in the
        // header would let a caller read the 31 undefined bits above bit 0,
        // so the declaration uses C's `bool` and `<stdbool.h>` is included.
        TypeKind::Bool => Some(("bool", "0 or 1")),
        TypeKind::F64 => Some(("double", "owned value")),
        // A string crosses by value, matching the `%yashy_str` the backend
        // emits. The copy shares a heap string's count, so the callee must not
        // free the caller's reference; the note says that in words.
        TypeKind::Str => Some(("yashy_str", "borrowed")),
        TypeKind::Ptr(_) | TypeKind::CPtr(_) => Some(("const void *", "borrowed")),
        TypeKind::Unit => Some(("void", "no value")),
        _ => None,
    }
}

/// A result's C spelling, its ownership marker and the note that explains it.
fn c_return(ty: &TypeKind) -> Option<(&'static str, &'static str, &'static str)> {
    match ty {
        TypeKind::I64 => Some(("int64_t", "", "owned value")),
        // The same one-byte spelling as a parameter: only bit 0 of the
        // returned register is defined, so `int` would be a lie.
        TypeKind::Bool => Some(("bool", "", "0 or 1")),
        TypeKind::F64 => Some(("double", "", "owned value")),
        TypeKind::Str => Some((
            "yashy_str",
            "YASHY_OWNED",
            "owned by value; release with yashy_str_release_value(&result)",
        )),
        TypeKind::Ptr(_) | TypeKind::CPtr(_) => Some((
            "void *",
            "YASHY_BORROWED",
            "borrowed; ownership stays in Yashy",
        )),
        TypeKind::Unit => Some(("void", "", "no result")),
        _ => None,
    }
}

/// Collect the export list from checked HIR.
pub fn exports(hir: &HirProgram, public: &BTreeSet<String>) -> (Vec<Export>, Vec<String>) {
    let mut out = Vec::new();
    let mut excluded = Vec::new();
    for item in &hir.items {
        let HirItem::Fn(function) = item else {
            continue;
        };
        if function.name.contains('.') || function.name.is_empty() {
            continue;
        }
        if !public.contains(&function.name) {
            continue;
        }
        match render(function) {
            Some((declaration, ownership, params, ret)) => out.push(Export {
                yashy_name: function.name.clone(),
                symbol: fn_symbol(&function.name),
                declaration,
                ownership,
                params,
                ret,
            }),
            None => excluded.push(function.name.clone()),
        }
    }
    out.sort_by(|left, right| left.symbol.cmp(&right.symbol));
    excluded.sort();
    (out, excluded)
}

fn render(function: &HirFn) -> Option<(String, String, Vec<(String, CType)>, CType)> {
    let mut params = Vec::new();
    let mut typed = Vec::new();
    let mut notes: Vec<&'static str> = Vec::new();
    for param in &function.params {
        let (c, note) = c_param(&param.ty.kind)?;
        let kind = c_type_param(&param.ty.kind)?;
        if note == "borrowed"
            && !notes.contains(&"borrowed parameters; the callee does not free them")
        {
            notes.push("borrowed parameters; the callee does not free them");
        }
        params.push(if c.ends_with('*') {
            format!("{c}{}", param.name)
        } else {
            format!("{c} {}", param.name)
        });
        typed.push((param.name.clone(), kind));
    }
    let (ret, marker, ret_note) = c_return(&function.ret.kind)?;
    let ret_kind = c_type_return(&function.ret.kind)?;
    if !notes.contains(&ret_note) {
        notes.push(ret_note);
    }
    let marker = if marker.is_empty() {
        String::new()
    } else {
        format!("{marker} ")
    };
    // `yashy_str *name`, not `yashy_str * name`: a pointer declarator binds
    // the star to the name in every C style guide.
    let separator = if ret.ends_with('*') { "" } else { " " };
    let declaration = format!(
        "{marker}{ret}{separator}{}({});",
        fn_symbol(&function.name),
        params.join(", ")
    );
    Some((declaration, notes.join("; "), typed, ret_kind))
}

/// Render the header document.
pub fn header(hir: &HirProgram, public: &BTreeSet<String>) -> String {
    let (exports, excluded) = exports(hir, public);
    let mut out = String::from(concat!(
        "/* Generated by `yashyc build --header`. Do not edit. */\n",
        "#ifndef YASHY_GENERATED_H\n",
        "#define YASHY_GENERATED_H\n",
        "#include <stdint.h>\n",
        "#include <stdbool.h>\n\n",
        "/* A C++ caller gets the C linkage the symbols were emitted with. */\n",
        "#ifdef __cplusplus\n",
        "extern \"C\" {\n",
        "#endif\n\n",
        "/* The ABI this header describes. A change to a declaration, a struct\n",
        "   layout or an ownership rule is a new version. Version 3 declares a\n",
        "   `bool` as C `bool`; version 2 spelled it `int`, whose upper bits the\n",
        "   emitted `i1` does not define. */\n",
        "#define YASHY_ABI_VERSION 3\n\n",
        "/* A result the caller releases with `yashy_str_release_value`. */\n",
        "#define YASHY_OWNED\n",
        "/* A result the caller must not free. */\n",
        "#define YASHY_BORROWED\n\n",
        "/* A string of 23 bytes or fewer keeps its bytes in `inline_bytes`; `cap`\n",
        "   is YASHY_STR_INLINE and `data` is unused. Read bytes with\n",
        "   `yashy_str_byte_at`, never by assuming `data` is always the buffer. */\n",
        "#define YASHY_STR_INLINE_CAP 23\n",
        "#define YASHY_STR_INLINE (-2)\n",
        "typedef struct {\n",
        "    int64_t refcount;\n",
        "    int64_t len;\n",
        "    int64_t cap;\n",
        "    char *data;\n",
        "    char inline_bytes[YASHY_STR_INLINE_CAP + 1];\n",
        "} yashy_str;\n\n",
        "/* The byte length, excluding the terminating NUL. */\n",
        "long long yashy_str_len(const yashy_str *s);\n",
        "/* One byte, for a short string whose bytes live in the header. */\n",
        "long long yashy_str_byte_at(const yashy_str *s, long long index);\n",
        "/* Releases one owned string returned by an exported function. */\n",
        "void yashy_str_release(yashy_str *s);\n",
        "/* Releases a by-value string in a caller-owned slot: frees the byte\n",
        "   buffer of a long result, never the slot itself. This is the release\n",
        "   for every `YASHY_OWNED` result above. */\n",
        "void yashy_str_release_value(yashy_str *s);\n\n",
    ));
    for export in &exports {
        out.push_str(&format!(
            "/* yashy: {} -- {} */\n{}\n",
            export.yashy_name, export.ownership, export.declaration
        ));
    }
    if !excluded.is_empty() {
        out.push_str(&format!(
            "\n/* Not exported (no C-compatible signature): {} */\n",
            excluded.join(", ")
        ));
    }
    out.push_str("\n#ifdef __cplusplus\n}\n#endif\n#endif /* YASHY_GENERATED_H */\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_c_type_tables_are_closed_and_direction_aware() {
        assert!(c_param(&TypeKind::I64).is_some());
        assert!(c_param(&TypeKind::Str).is_some());
        assert!(c_param(&TypeKind::Unit).is_some());
        assert!(c_param(&TypeKind::Never).is_none());
        let int_type = || yashy_hir::ty::Type {
            kind: TypeKind::I64,
            span: yashy_common::Span::SYNTHETIC,
        };
        assert!(c_param(&TypeKind::Map(Box::new(int_type()), Box::new(int_type()))).is_none());
        assert!(c_return(&TypeKind::Map(Box::new(int_type()), Box::new(int_type()))).is_none());
        // A string crosses by value both ways, matching the backend's
        // `%yashy_str`; the result is owned and the parameter is borrowed.
        assert_eq!(c_param(&TypeKind::Str).map(|(c, _)| c), Some("yashy_str"));
        assert_eq!(
            c_return(&TypeKind::Str).map(|(c, marker, _)| (c, marker)),
            Some(("yashy_str", "YASHY_OWNED"))
        );
    }
}
