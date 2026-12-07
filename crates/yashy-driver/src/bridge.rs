//! Host-language bridges generated from the compiler's export list.
//!
//! The bridge is the same list the C header renders: only top-level `pub fn`s
//! with a C-representable signature cross the boundary. A generator never
//! invents a signature; it spells the one the header already promised, so a
//! change to the export list moves the header and every bridge together.
//!
//! Today the generated glue covers the scalar ABI: `int`, `bool`, `double`,
//! `void *` and `void`. A `string` crosses as a by-value `yashy_str` record,
//! which needs a host-side copy of the 48-byte layout; a generator that has not
//! been taught that layout names the function in its `unbridged` list rather
//! than guessing. The C header still exports it.
//!
//! The renderers that ship are the ones whose hosts this checkout can
//! actually run: Ruby (Fiddle), Go (cgo), .NET (P/Invoke), Java (JNI
//! through a generated C stub, and Panama FFM with no C at all), Lua (a
//! generated C module), Node (the built-in `node:ffi`) and PHP (FFI). A
//! host whose glue is not generated here stays a named exception in
//! `docs/interop-matrix.md`.

use std::collections::BTreeSet;

use yashy_hir::hir::HirProgram;

use crate::c_header_emit::{exports, CType, Export};

/// A host language with a generated bridge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Host {
    Ruby,
    Go,
    DotNet,
    Java,
    Panama,
    R,
    Swift,
    Lua,
    Node,
    Php,
}

impl Host {
    /// The `--host` spelling.
    pub fn name(self) -> &'static str {
        match self {
            Host::Ruby => "ruby",
            Host::Go => "go",
            Host::DotNet => "dotnet",
            Host::Java => "java",
            Host::Panama => "panama",
            Host::R => "r",
            Host::Swift => "swift",
            Host::Lua => "lua",
            Host::Node => "node",
            Host::Php => "php",
        }
    }

    /// The hosts this build can generate.
    pub const ALL: &'static [Host] = &[
        Host::Ruby,
        Host::Go,
        Host::DotNet,
        Host::Java,
        Host::Panama,
        Host::R,
        Host::Swift,
        Host::Lua,
        Host::Node,
        Host::Php,
    ];

    /// Parse a `--host` value, or name the supported set.
    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "ruby" => Ok(Host::Ruby),
            "go" => Ok(Host::Go),
            "dotnet" | "csharp" => Ok(Host::DotNet),
            "java" => Ok(Host::Java),
            "panama" | "ffm" | "panama-ffm" => Ok(Host::Panama),
            "r" => Ok(Host::R),
            "swift" => Ok(Host::Swift),
            "lua" => Ok(Host::Lua),
            "node" | "js" | "javascript" => Ok(Host::Node),
            "php" => Ok(Host::Php),
            other => Err(format!(
                "unknown bridge host `{other}`; supported: {}",
                Self::ALL
                    .iter()
                    .map(|host| host.name())
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        }
    }
}

/// One generated file, path relative to the bridge output directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GeneratedFile {
    pub path: String,
    pub contents: String,
}

/// Everything one host needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bridge {
    pub host: Host,
    pub files: Vec<GeneratedFile>,
    /// Exported functions the scalar bridge cannot spell, with the reason.
    pub unbridged: Vec<String>,
}

/// The binding name a host loads the Yashy library by.
///
/// Ruby loads a path at run time, so it ignores this. Go links `-l<library>`
/// from the generated directory; .NET passes it to `DllImport`; Java passes
/// it to `System.loadLibrary` (the JNI shim, not the Yashy library itself).
/// The default is the stem a plain `yashyc build --emit=cdylib` writes for
/// `lib.ya`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    pub library: String,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            library: "yashy".to_string(),
        }
    }
}

/// Render the bridge for one host from checked HIR and the public surface.
pub fn generate(
    host: Host,
    hir: &HirProgram,
    public: &BTreeSet<String>,
    options: &Options,
) -> Bridge {
    let (all, excluded) = exports(hir, public);
    let mut bridged = Vec::new();
    let mut unbridged = excluded.clone();
    for export in all {
        if bridged_for(host, &export) {
            bridged.push(export);
        } else if export.ret == CType::Str || export.params.iter().any(|(_, ty)| *ty == CType::Str)
        {
            let why = match host {
                // Fiddle has no struct-by-value on the SysV ABI, and
                // node:ffi has no struct type: a by-value `yashy_str`
                // cannot cross there yet, so the export is named rather
                // than guessed at.
                Host::Ruby => "Fiddle cannot pass a struct by value on every ABI",
                Host::Node => "node:ffi has no struct type",
                _ => "a string crosses as a by-value `yashy_str`",
            };
            unbridged.push(format!(
                "{} (a string crosses as a by-value `yashy_str`, which {})",
                export.yashy_name, why
            ));
        } else {
            unbridged.push(format!(
                "{} (a string crosses as a by-value `yashy_str`)",
                export.yashy_name
            ));
        }
    }
    unbridged.sort();

    let files = match host {
        Host::Ruby => vec![GeneratedFile {
            path: "yashy_bridge.rb".to_string(),
            contents: ruby(&bridged, &unbridged),
        }],
        Host::Go => vec![GeneratedFile {
            path: "yashy_bridge.go".to_string(),
            contents: go(&bridged, &unbridged, &options.library),
        }],
        Host::DotNet => vec![GeneratedFile {
            path: "YashyBridge.cs".to_string(),
            contents: dotnet(&bridged, &unbridged, &options.library),
        }],
        Host::Java => vec![
            GeneratedFile {
                path: "YashyBridge.java".to_string(),
                contents: java(&bridged, &unbridged, &options.library),
            },
            GeneratedFile {
                path: "yashy_bridge_jni.c".to_string(),
                contents: java_c(&bridged, &unbridged),
            },
        ],
        Host::Panama => vec![GeneratedFile {
            path: "YashyBridge.java".to_string(),
            contents: panama(&bridged, &unbridged, &options.library),
        }],
        Host::R => vec![
            GeneratedFile {
                path: "yashy_bridge.c".to_string(),
                contents: r_c(&bridged, &unbridged),
            },
            GeneratedFile {
                path: "yashy_bridge.R".to_string(),
                contents: r_r(&bridged, &unbridged),
            },
        ],
        Host::Swift => vec![
            GeneratedFile {
                path: "yashy_bridge.h".to_string(),
                contents: swift_header(&bridged, &unbridged),
            },
            GeneratedFile {
                path: "module.modulemap".to_string(),
                contents: "module YashyBridge {\n    header \"yashy_bridge.h\"\n    export *\n}\n"
                    .to_string(),
            },
            GeneratedFile {
                path: "YashyBridge.swift".to_string(),
                contents: swift(&bridged, &unbridged),
            },
        ],
        Host::Lua => vec![GeneratedFile {
            path: "yashy_bridge_lua.c".to_string(),
            contents: lua_c(&bridged, &unbridged),
        }],
        Host::Node => vec![GeneratedFile {
            path: "yashy_bridge.js".to_string(),
            contents: node_js(&bridged, &unbridged),
        }],
        Host::Php => vec![GeneratedFile {
            path: "yashy_bridge.php".to_string(),
            contents: php(&bridged, &unbridged),
        }],
    };
    Bridge {
        host,
        files,
        unbridged,
    }
}

/// Whether an export fits this host's slice of the ABI.
///
/// Every host takes the scalar types. A `string` crosses as a by-value
/// `yashy_str` record, which Go, .NET, Java, Lua and PHP can pass; Ruby's
/// Fiddle and Node's `node:ffi` have no struct-by-value on every ABI, so
/// they keep naming string signatures unbridged. A `void` parameter has
/// no host spelling, so only the result may be void.
fn bridged_for(host: Host, export: &Export) -> bool {
    let strings = matches!(
        host,
        Host::Go
            | Host::DotNet
            | Host::Java
            | Host::Panama
            | Host::R
            | Host::Swift
            | Host::Lua
            | Host::Php
    );
    export.params.iter().all(|(_, ty)| match ty {
        CType::Str => strings,
        CType::Int | CType::Bool | CType::Double | CType::Ptr => true,
        CType::Void => false,
    }) && match export.ret {
        CType::Str => strings,
        CType::Int | CType::Bool | CType::Double | CType::Ptr | CType::Void => true,
    }
}

/// The ownership sentence every generated file carries.
fn ownership_lines() -> &'static str {
    "A pointer parameter is borrowed for the call; a pointer result is borrowed and ownership stays in Yashy. A string crosses through the runtime's yashy_str_from_bytes/yashy_str_take staging and is released with yashy_str_release_value after the call; a string result is copied out and released the same way. A signature this bridge cannot spell is listed as unbridged below."
}

fn ruby(exports: &[Export], unbridged: &[String]) -> String {
    let mut out = String::from(
        "# Generated by `yashyc bridge --host ruby`. Do not edit.\n\
         #\n\
         # Ownership: ",
    );
    out.push_str(ownership_lines());
    out.push_str("\nrequire \"fiddle\"\n\nmodule YashyBridge\n");
    out.push_str(concat!(
        "  # Opens the Yashy shared library and returns its bound functions.\n",
        "  def self.load(path)\n",
        "    Functions.new(Fiddle.dlopen(path))\n",
        "  end\n\n",
    ));
    out.push_str("  class Functions\n    def initialize(library)\n");
    for export in exports {
        out.push_str(&format!(
            "      @{0} = Fiddle::Function.new(library[\"{1}\"], [{2}], {3})\n",
            export.yashy_name,
            export.symbol,
            export
                .params
                .iter()
                .map(|(_, ty)| ruby_type(*ty))
                .collect::<Vec<_>>()
                .join(", "),
            ruby_type(export.ret),
        ));
    }
    out.push_str("    end\n\n");
    for export in exports {
        // Fiddle's TYPE_CHAR takes an Integer, so a Ruby `false` would raise
        // TypeError at the boundary. The wrapper converts a bool parameter to
        // the 0/1 the C ABI carries; the result stays an Integer 0 or 1.
        let args = export
            .params
            .iter()
            .map(|(name, ty)| {
                if *ty == CType::Bool {
                    format!("({name} ? 1 : 0)")
                } else {
                    name.clone()
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        out.push_str(&format!(
            "    def {}({})\n      @{}.call({})\n    end\n\n",
            export.yashy_name,
            export
                .params
                .iter()
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            export.yashy_name,
            args,
        ));
    }
    out.push_str("  end\nend\n");
    if !unbridged.is_empty() {
        out.push_str("\n# Not bridged:\n");
        for name in unbridged {
            out.push_str(&format!("#   {name}\n"));
        }
    }
    out
}

fn ruby_type(ty: CType) -> &'static str {
    match ty {
        CType::Int => "Fiddle::TYPE_LONG_LONG",
        CType::Bool => "Fiddle::TYPE_CHAR",
        CType::Double => "Fiddle::TYPE_DOUBLE",
        CType::Ptr => "Fiddle::TYPE_VOIDP",
        CType::Void => "Fiddle::TYPE_VOID",
        CType::Str => "Fiddle::TYPE_VOIDP",
    }
}

fn go(exports: &[Export], unbridged: &[String], library: &str) -> String {
    let mut out = String::from(
        "// Generated by `yashyc bridge --host go`. Do not edit.\n\
         //\n\
         // Ownership: ",
    );
    out.push_str(ownership_lines());
    out.push_str(
        "\n//\n// Link: `-L${SRCDIR} -l<library>` finds `lib<library>.so`/`.dylib` on Unix.\n\
         // Windows links an import library, not the DLL: produce it from the\n\
         // export list with `dlltool -d <library>.def -l lib<library>.dll.a`\n\
         // (an MSVC-targeting linker looks for `<library>.lib`; the same file\n\
         // under that name works).\n",
    );
    out.push_str("package main\n\n/*\n");
    out.push_str(&format!("#cgo LDFLAGS: -L${{SRCDIR}} -l{library}\n"));
    out.push_str("#include <stdint.h>\n#include <stdbool.h>\n\n");
    // The by-value string record every string signature crosses in, and
    // the runtime staging helpers the wrappers stage through.
    out.push_str(
        "typedef struct {\n    long long refcount;\n    long long len;\n    long long cap;\n    char *data;\n    char inline_bytes[24];\n} yashy_str;\n\
         yashy_str *yashy_str_from_bytes(const unsigned char *bytes, long long len);\n\
         void yashy_str_take(yashy_str *s, yashy_str *out);\n\
         long long yashy_str_len(const yashy_str *s);\n\
         long long yashy_str_byte_at(const yashy_str *s, long long index);\n\
         void yashy_str_release_value(yashy_str *s);\n\
         static yashy_str yashy_str_from_go(const char *bytes, long long len) {\n    \
         yashy_str *heap = yashy_str_from_bytes((const unsigned char *)bytes, len);\n    \
         yashy_str out;\n    yashy_str_take(heap, &out);\n    return out;\n}\n\n",
    );
    for export in exports {
        out.push_str(&format!(
            "{} {}({});\n",
            go_c_type(export.ret),
            export.symbol,
            export
                .params
                .iter()
                .map(|(name, ty)| format!("{} {}", go_c_type(*ty), name))
                .collect::<Vec<_>>()
                .join(", "),
        ));
    }
    out.push_str("*/\nimport \"C\"\n");
    let needs_unsafe = exports.iter().any(|export| {
        export.ret == CType::Str
            || export
                .params
                .iter()
                .any(|(_, ty)| matches!(ty, CType::Ptr | CType::Str))
    });
    if needs_unsafe {
        out.push_str("import \"unsafe\"\n");
    }
    out.push('\n');
    let has_strings = exports.iter().any(|export| {
        export.ret == CType::Str || export.params.iter().any(|(_, ty)| *ty == CType::Str)
    });
    if has_strings {
        out.push_str(
            "func yashyString(s C.yashy_str) string {\n\t\
             n := C.yashy_str_len(&s)\n\t\
             b := make([]byte, n)\n\t\
             for i := C.longlong(0); i < n; i++ {\n\t\t\
             b[i] = byte(C.yashy_str_byte_at(&s, i))\n\t\
             }\n\t\
             C.yashy_str_release_value(&s)\n\t\
             return string(b)\n\
             }\n\n\
             func yashyStrArg(value string) C.yashy_str {\n\t\
             b := []byte(value)\n\t\
             if len(b) == 0 {\n\t\treturn C.yashy_str_from_go(nil, 0)\n\t\
             }\n\t\
             return C.yashy_str_from_go((*C.char)(unsafe.Pointer(&b[0])), C.longlong(len(b)))\n\
             }\n\n",
        );
    }
    for export in exports {
        let params = export
            .params
            .iter()
            .map(|(name, ty)| format!("{} {}", go_name(name), go_type(*ty)))
            .collect::<Vec<_>>()
            .join(", ");
        let mut body = String::new();
        let mut args: Vec<String> = Vec::new();
        let mut slots: Vec<String> = Vec::new();
        for (index, (name, ty)) in export.params.iter().enumerate() {
            match ty {
                CType::Str => {
                    let slot = format!("slot{index}");
                    body.push_str(&format!("\t{slot} := yashyStrArg({})\n", go_name(name)));
                    slots.push(slot.clone());
                    args.push(slot);
                }
                _ => args.push(go_cast(name, *ty)),
            }
        }
        let call = format!("C.{}({})", export.symbol, args.join(", "));
        let releases = slots
            .iter()
            .map(|slot| format!("\tC.yashy_str_release_value(&{slot})\n"))
            .collect::<String>();
        match export.ret {
            CType::Void => out.push_str(&format!(
                "func {}({params}) {{\n\t{call}\n{releases}}}\n\n",
                pascal(&export.yashy_name),
            )),
            CType::Str => out.push_str(&format!(
                "func {}({params}) string {{\n{body}\tresult := {call}\n{releases}\treturn yashyString(result)\n}}\n\n",
                pascal(&export.yashy_name),
            )),
            ret => out.push_str(&format!(
                "func {}({params}) {} {{\n{body}\tresult := {call}\n{releases}\treturn {}(result)\n}}\n\n",
                pascal(&export.yashy_name),
                go_type(ret),
                go_type(ret),
            )),
        }
    }
    if !unbridged.is_empty() {
        out.push_str("// Not bridged:\n");
        for name in unbridged {
            out.push_str(&format!("//   {name}\n"));
        }
    }
    out
}

fn go_c_type(ty: CType) -> &'static str {
    match ty {
        CType::Int => "int64_t",
        CType::Bool => "bool",
        CType::Double => "double",
        CType::Ptr => "void *",
        CType::Void => "void",
        CType::Str => "yashy_str",
    }
}

fn go_type(ty: CType) -> &'static str {
    match ty {
        CType::Int => "int64",
        CType::Bool => "bool",
        CType::Double => "float64",
        CType::Ptr => "unsafe.Pointer",
        CType::Void => "",
        CType::Str => "string",
    }
}

fn go_name(name: &str) -> String {
    // A Yashy identifier is already a Go identifier; only a leading underscore
    // or a keyword would need a rewrite, and the export list cannot produce
    // either today.
    name.to_string()
}

fn go_cast(name: &str, ty: CType) -> String {
    match ty {
        CType::Int => format!("C.int64_t({name})"),
        CType::Bool => format!("C.bool({name})"),
        CType::Double => format!("C.double({name})"),
        CType::Ptr => name.to_string(),
        CType::Void => name.to_string(),
        CType::Str => name.to_string(),
    }
}

fn pascal(name: &str) -> String {
    name.split('_')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect()
}

fn dotnet(exports: &[Export], unbridged: &[String], library: &str) -> String {
    let has_strings = exports.iter().any(|export| {
        export.ret == CType::Str || export.params.iter().any(|(_, ty)| *ty == CType::Str)
    });
    let mut out = String::from(
        "// Generated by `yashyc bridge --host dotnet`. Do not edit.\n\
         //\n\
         // Ownership: ",
    );
    out.push_str(ownership_lines());
    out.push_str("\nusing System;\nusing System.Runtime.InteropServices;\n");
    if has_strings {
        out.push_str("using System.Text;\n");
    }
    out.push('\n');
    if has_strings {
        out.push_str(
            "[StructLayout(LayoutKind.Sequential)]\n\
             public struct YashyStr\n\
             {\n    \
             public long RefCount;\n    \
             public long Len;\n    \
             public long Cap;\n    \
             public IntPtr Data;\n    \
             [MarshalAs(UnmanagedType.ByValArray, SizeConst = 24)]\n    \
             public byte[] InlineBytes;\n\
             }\n\n",
        );
    }
    out.push_str("public static class YashyBridge\n{\n");
    out.push_str(&format!(
        "    private const string Library = \"{library}\";\n\n"
    ));
    if has_strings {
        out.push_str(
            "    [DllImport(Library, EntryPoint = \"yashy_str_from_bytes\")]\n    \
             private static extern IntPtr YashyStrFromBytes(byte[] bytes, long len);\n\n    \
             [DllImport(Library, EntryPoint = \"yashy_str_take\")]\n    \
             private static extern void YashyStrTake(IntPtr heap, ref YashyStr slot);\n\n    \
             [DllImport(Library, EntryPoint = \"yashy_str_len\")]\n    \
             private static extern long YashyStrNativeLen(ref YashyStr value);\n\n    \
             [DllImport(Library, EntryPoint = \"yashy_str_byte_at\")]\n    \
             private static extern long YashyStrNativeByteAt(ref YashyStr value, long index);\n\n    \
             [DllImport(Library, EntryPoint = \"yashy_str_release_value\")]\n    \
             private static extern void YashyStrReleaseValue(ref YashyStr slot);\n\n    \
             private static YashyStr YashyStrFromString(string value)\n    {\n        \
             byte[] bytes = Encoding.UTF8.GetBytes(value);\n        \
             IntPtr heap = YashyStrFromBytes(bytes, bytes.Length);\n        \
             var slot = new YashyStr { InlineBytes = new byte[24] };\n        \
             YashyStrTake(heap, ref slot);\n        \
             return slot;\n    }\n\n    \
             private static string YashyStrToString(YashyStr value)\n    {\n        \
             long len = YashyStrNativeLen(ref value);\n        \
             var bytes = new byte[len];\n        \
             for (long i = 0; i < len; i++)\n        {\n            \
             bytes[i] = (byte)YashyStrNativeByteAt(ref value, i);\n        }\n        \
             YashyStrReleaseValue(ref value);\n        \
             return Encoding.UTF8.GetString(bytes);\n    }\n\n",
        );
    }
    for export in exports {
        // C's `bool` is one byte; P/Invoke's default `bool` marshalling is a
        // four-byte Win32 `BOOL`, so every bool must say `UnmanagedType.I1`.
        let ret_attribute = if export.ret == CType::Bool {
            "[return: MarshalAs(UnmanagedType.I1)] "
        } else {
            ""
        };
        let name = pascal(&export.yashy_name);
        let native_params = export
            .params
            .iter()
            .map(|(pname, ty)| dotnet_param(pname, *ty))
            .collect::<Vec<_>>()
            .join(", ");
        let touches_strings =
            export.ret == CType::Str || export.params.iter().any(|(_, ty)| *ty == CType::Str);
        if !touches_strings {
            out.push_str(&format!(
                "    [DllImport(Library, EntryPoint = \"{}\")]\n    {}public static extern {} {}({});\n\n",
                export.symbol,
                ret_attribute,
                dotnet_type(export.ret),
                name,
                native_params,
            ));
            continue;
        }
        // String signatures cross through the staging helpers: the native
        // declaration takes the by-value record, the public wrapper takes
        // and answers host strings.
        out.push_str(&format!(
            "    [DllImport(Library, EntryPoint = \"{}\")]\n    {}private static extern {} {}Native({});\n\n",
            export.symbol,
            ret_attribute,
            dotnet_type(export.ret),
            name,
            native_params,
        ));
        let managed_params = export
            .params
            .iter()
            .map(|(pname, ty)| {
                let managed = if *ty == CType::Str {
                    "string"
                } else {
                    dotnet_type(*ty)
                };
                format!("{} {}", managed, pascal(pname))
            })
            .collect::<Vec<_>>()
            .join(", ");
        let managed_ret = if export.ret == CType::Str {
            "string"
        } else {
            dotnet_type(export.ret)
        };
        let mut body = String::new();
        let mut args: Vec<String> = Vec::new();
        let mut slots: Vec<String> = Vec::new();
        for (index, (pname, ty)) in export.params.iter().enumerate() {
            match ty {
                CType::Str => {
                    let slot = format!("slot{index}");
                    body.push_str(&format!(
                        "        var {slot} = YashyStrFromString({});\n",
                        pascal(pname)
                    ));
                    slots.push(slot.clone());
                    args.push(slot);
                }
                _ => args.push(pascal(pname)),
            }
        }
        let call = format!("{}Native({})", name, args.join(", "));
        let releases = slots
            .iter()
            .map(|slot| format!("        YashyStrReleaseValue(ref {slot});\n"))
            .collect::<String>();
        match export.ret {
            CType::Void => {
                body.push_str(&format!("        {call};\n{releases}"));
                out.push_str(&format!(
                    "    public static void {}({managed_params})\n    {{\n{body}    }}\n\n",
                    name
                ));
            }
            CType::Str => {
                body.push_str(&format!(
                    "        var result = {call};\n{releases}        return YashyStrToString(result);\n"
                ));
                out.push_str(&format!(
                    "    public static string {}({managed_params})\n    {{\n{body}    }}\n\n",
                    name
                ));
            }
            _ => {
                body.push_str(&format!(
                    "        var result = {call};\n{releases}        return result;\n"
                ));
                out.push_str(&format!(
                    "    public static {} {}({managed_params})\n    {{\n{body}    }}\n\n",
                    managed_ret, name
                ));
            }
        }
    }
    out.push_str("}\n");
    if !unbridged.is_empty() {
        out.push_str("\n// Not bridged:\n");
        for name in unbridged {
            out.push_str(&format!("//   {name}\n"));
        }
    }
    out
}

fn dotnet_type(ty: CType) -> &'static str {
    match ty {
        CType::Int => "long",
        CType::Bool => "bool",
        CType::Double => "double",
        CType::Ptr => "IntPtr",
        CType::Void => "void",
        CType::Str => "YashyStr",
    }
}

fn dotnet_param(name: &str, ty: CType) -> String {
    match ty {
        CType::Bool => format!("[MarshalAs(UnmanagedType.I1)] bool {}", pascal(name)),
        _ => format!("{} {}", dotnet_type(ty), pascal(name)),
    }
}

fn java(exports: &[Export], unbridged: &[String], library: &str) -> String {
    let mut out = String::from(
        "// Generated by `yashyc bridge --host java`. Do not edit.\n\
         //\n\
         // Ownership: ",
    );
    out.push_str(ownership_lines());
    out.push_str(&format!(
        "\npublic final class YashyBridge {{\n\
         \x20   static {{\n\
         \x20       System.loadLibrary(\"{library}\");\n\
         \x20   }}\n\n\
         \x20   private YashyBridge() {{\n    }}\n\n"
    ));
    for export in exports {
        out.push_str(&format!(
            "    public static native {} {}({});\n",
            java_type(export.ret),
            camel(&export.yashy_name),
            export
                .params
                .iter()
                .map(|(name, ty)| format!("{} {}", java_type(*ty), name))
                .collect::<Vec<_>>()
                .join(", "),
        ));
    }
    out.push_str("}\n");
    if !unbridged.is_empty() {
        out.push_str("\n// Not bridged:\n");
        for name in unbridged {
            out.push_str(&format!("//   {name}\n"));
        }
    }
    out
}

fn java_c(exports: &[Export], unbridged: &[String]) -> String {
    let mut out = String::from(
        "/* Generated by `yashyc bridge --host java`. Do not edit. */\n\
         /*\n\
         Ownership: ",
    );
    out.push_str(ownership_lines());
    out.push_str(
        "\n\nBuild (from the directory holding the Yashy shared library):\n\
         \n    cc -shared -fPIC -I\"$JAVA_HOME/include\" \\\n        -I\"$JAVA_HOME/include/<platform>\" \\\n        yashy_bridge_jni.c -L. -lmathx -o lib<library>.so\n\
         \nWindows links an import library built from the export list with\n\
         dlltool; the Java side then loads this shim with\n\
         System.loadLibrary and -Djava.library.path pointing here.\n\
         */\n\
         #include <jni.h>\n#include <stdint.h>\n#include <stdbool.h>\n#include <stdlib.h>\n\n",
    );
    out.push_str(
        "typedef struct {\n    long long refcount;\n    long long len;\n    long long cap;\n    char *data;\n    char inline_bytes[24];\n} yashy_str;\n\
         yashy_str *yashy_str_from_bytes(const unsigned char *bytes, long long len);\n\
         void yashy_str_take(yashy_str *s, yashy_str *out);\n\
         long long yashy_str_len(const yashy_str *s);\n\
         long long yashy_str_byte_at(const yashy_str *s, long long index);\n\
         void yashy_str_release_value(yashy_str *s);\n\n",
    );
    for export in exports {
        out.push_str(&format!(
            "{} {}({});\n",
            go_c_type(export.ret),
            export.symbol,
            export
                .params
                .iter()
                .map(|(name, ty)| format!("{} {}", go_c_type(*ty), name))
                .collect::<Vec<_>>()
                .join(", "),
        ));
    }
    out.push('\n');
    for export in exports {
        let params = export
            .params
            .iter()
            .map(|(name, ty)| format!("{} {}", jni_type(*ty), name))
            .collect::<Vec<_>>()
            .join(", ");
        let signature = if params.is_empty() {
            "JNIEnv *env, jclass cls".to_string()
        } else {
            format!("JNIEnv *env, jclass cls, {params}")
        };
        let mut prologue = String::new();
        let mut epilogue = String::new();
        let mut args: Vec<String> = Vec::new();
        for (index, (name, ty)) in export.params.iter().enumerate() {
            match ty {
                CType::Str => {
                    prologue.push_str(&format!(
                        "    const char *a{index}_chars = (*env)->GetStringUTFChars(env, {name}, NULL);\n    \
                         jsize a{index}_len = (*env)->GetStringUTFLength(env, {name});\n    \
                         yashy_str *a{index}_heap = yashy_str_from_bytes(\n        \
                         (const unsigned char *)a{index}_chars, (long long)a{index}_len);\n    \
                         yashy_str a{index}_slot;\n    \
                         yashy_str_take(a{index}_heap, &a{index}_slot);\n    \
                         (*env)->ReleaseStringUTFChars(env, {name}, a{index}_chars);\n"
                    ));
                    epilogue.push_str(&format!("    yashy_str_release_value(&a{index}_slot);\n"));
                    args.push(format!("a{index}_slot"));
                }
                _ => args.push(jni_to_c(name, *ty)),
            }
        }
        let call = format!("{}({})", export.symbol, args.join(", "));
        let head = format!(
            "JNIEXPORT {} JNICALL Java_YashyBridge_{}({}) {{\n    (void)env;\n    (void)cls;\n{prologue}",
            jni_type(export.ret),
            camel(&export.yashy_name),
            signature,
        );
        match export.ret {
            CType::Void => {
                out.push_str(&format!("{head}    {call};\n{epilogue}}}\n\n"));
            }
            CType::Str => {
                out.push_str(&format!(
                    "{head}\
                     yashy_str result = {call};\n\
                     long long len = yashy_str_len(&result);\n\
                     char *buf = (char *)malloc((size_t)len + 1);\n\
                     for (long long i = 0; i < len; i++) {{\n        \
                     buf[i] = (char)yashy_str_byte_at(&result, i);\n    \
                     }}\n    \
                     buf[len] = '\\0';\n    \
                     jstring out = (*env)->NewStringUTF(env, buf);\n    \
                     free(buf);\n\
                     {epilogue}\
                     yashy_str_release_value(&result);\n    \
                     return out;\n}}\n\n"
                ));
            }
            ret => {
                out.push_str(&format!(
                    "{head}    {} result = {call};\n{epilogue}    return {}result;\n}}\n\n",
                    go_c_type(ret),
                    jni_from_c(ret),
                ));
            }
        }
    }
    if !unbridged.is_empty() {
        out.push_str("/* Not bridged:\n");
        for name in unbridged {
            out.push_str(&format!("   {name}\n"));
        }
        out.push_str(" */\n");
    }
    out
}

fn panama_layout(ty: CType) -> &'static str {
    match ty {
        CType::Int => "ValueLayout.JAVA_LONG",
        // C `bool` is one byte; the Foreign Function API has no boolean
        // layout, so the byte crosses and the wrapper converts.
        CType::Bool => "ValueLayout.JAVA_BYTE",
        CType::Double => "ValueLayout.JAVA_DOUBLE",
        CType::Ptr => "ValueLayout.ADDRESS",
        CType::Str => "YASHY_STR",
        CType::Void => "ValueLayout.JAVA_BYTE",
    }
}

fn panama_descriptor(export: &Export) -> String {
    let params = export
        .params
        .iter()
        .map(|(_, ty)| panama_layout(*ty))
        .collect::<Vec<_>>()
        .join(", ");
    let args = if params.is_empty() {
        String::new()
    } else {
        format!(", {params}")
    };
    match export.ret {
        CType::Void => format!("FunctionDescriptor.ofVoid({params})"),
        ret => format!("FunctionDescriptor.of({}{args})", panama_layout(ret)),
    }
}

fn panama_handle(symbol: &str) -> String {
    format!(
        "MH_{}",
        symbol
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_uppercase()
                } else {
                    '_'
                }
            })
            .collect::<String>()
    )
}

fn panama(exports: &[Export], unbridged: &[String], library: &str) -> String {
    let escaped = library.replace('\\', "\\\\").replace('"', "\\\"");
    let mut out = String::from(
        "// Generated by `yashyc bridge --host panama`. Do not edit.\n//\n// Ownership: ",
    );
    out.push_str(ownership_lines());
    out.push_str(&format!(
        "\n//\n// No C stub: every call goes through the Foreign Function &\n\
         // Memory API (Panama) directly. The library is named by the\n\
         // `yashy.library` system property, defaulting to \"{escaped}\" (a\n\
         // library name or an absolute path). Requires JDK 22+; on JDK 21\n\
         // compile and run with `--enable-preview --release 21` /\n\
         // `java --enable-preview`.\n\
         import java.lang.foreign.Arena;\n\
         import java.lang.foreign.FunctionDescriptor;\n\
         import java.lang.foreign.Linker;\n\
         import java.lang.foreign.MemoryLayout;\n\
         import java.lang.foreign.MemorySegment;\n\
         import java.lang.foreign.SymbolLookup;\n\
         import java.lang.foreign.ValueLayout;\n\
         import java.lang.invoke.MethodHandle;\n\
         import java.nio.charset.StandardCharsets;\n\n\
         public final class YashyBridge {{\n\
         \x20   private static final String LIBRARY =\n\
         \x20       System.getProperty(\"yashy.library\", \"{escaped}\");\n\n\
         \x20   private static final MemoryLayout YASHY_STR = MemoryLayout.structLayout(\n\
         \x20       ValueLayout.JAVA_LONG.withName(\"refcount\"),\n\
         \x20       ValueLayout.JAVA_LONG.withName(\"len\"),\n\
         \x20       ValueLayout.JAVA_LONG.withName(\"cap\"),\n\
         \x20       ValueLayout.ADDRESS.withName(\"data\"),\n\
         \x20       MemoryLayout.sequenceLayout(24, ValueLayout.JAVA_BYTE).withName(\"inline_bytes\")\n\
         \x20   ).withName(\"yashy_str\");\n\n\
         \x20   private static final MethodHandle MH_YASHY_STR_FROM_BYTES;\n\
         \x20   private static final MethodHandle MH_YASHY_STR_TAKE;\n\
         \x20   private static final MethodHandle MH_YASHY_STR_LEN;\n\
         \x20   private static final MethodHandle MH_YASHY_STR_BYTE_AT;\n\
         \x20   private static final MethodHandle MH_YASHY_STR_RELEASE_VALUE;\n"
    ));
    for export in exports {
        out.push_str(&format!(
            "    private static final MethodHandle {};\n",
            panama_handle(&export.symbol)
        ));
    }
    out.push_str(
        "\n    static {\n        try {\n            SymbolLookup lookup = SymbolLookup.libraryLookup(LIBRARY, Arena.global());\n",
    );
    let helpers: [(&str, &str); 5] = [
        (
            "MH_YASHY_STR_FROM_BYTES",
            "FunctionDescriptor.of(ValueLayout.ADDRESS, ValueLayout.ADDRESS, ValueLayout.JAVA_LONG)",
        ),
        (
            "MH_YASHY_STR_TAKE",
            "FunctionDescriptor.ofVoid(ValueLayout.ADDRESS, ValueLayout.ADDRESS)",
        ),
        (
            "MH_YASHY_STR_LEN",
            "FunctionDescriptor.of(ValueLayout.JAVA_LONG, ValueLayout.ADDRESS)",
        ),
        (
            "MH_YASHY_STR_BYTE_AT",
            "FunctionDescriptor.of(ValueLayout.JAVA_LONG, ValueLayout.ADDRESS, ValueLayout.JAVA_LONG)",
        ),
        (
            "MH_YASHY_STR_RELEASE_VALUE",
            "FunctionDescriptor.ofVoid(ValueLayout.ADDRESS)",
        ),
    ];
    for (field, descriptor) in helpers {
        let symbol = field.trim_start_matches("MH_").to_lowercase();
        out.push_str(&format!(
            "            {field} = link(lookup, \"{symbol}\", {descriptor});\n"
        ));
    }
    for export in exports {
        out.push_str(&format!(
            "            {} = link(lookup, \"{}\", {});\n",
            panama_handle(&export.symbol),
            export.symbol,
            panama_descriptor(export)
        ));
    }
    out.push_str(
        "        } catch (Throwable t) {\n            throw new ExceptionInInitializerError(t);\n        }\n    }\n\n\
         \x20   private YashyBridge() {\n    }\n\n\
         \x20   private static MethodHandle link(SymbolLookup lookup, String name, FunctionDescriptor descriptor) {\n\
         \x20       MemorySegment address = lookup.find(name).orElseThrow(() -> new UnsatisfiedLinkError(name));\n\
         \x20       return Linker.nativeLinker().downcallHandle(address, descriptor);\n\
         \x20   }\n\n\
         \x20   private static MemorySegment strFromString(String value) {\n\
         \x20       byte[] bytes = value.getBytes(StandardCharsets.UTF_8);\n\
         \x20       try (Arena arena = Arena.ofConfined()) {\n\
         \x20           MemorySegment heap = (MemorySegment) MH_YASHY_STR_FROM_BYTES.invokeExact(\n\
         \x20               arena.allocateFrom(bytes, StandardCharsets.UTF_8), (long) bytes.length);\n\
         \x20           MemorySegment slot = Arena.ofAuto().allocate(YASHY_STR);\n\
         \x20           MH_YASHY_STR_TAKE.invokeExact(heap, slot);\n\
         \x20           return slot;\n\
         \x20       } catch (Throwable t) {\n\
         \x20           throw new RuntimeException(t);\n\
         \x20       }\n\
         \x20   }\n\n\
         \x20   private static String strToString(MemorySegment result) {\n\
         \x20       try {\n\
         \x20           long len = (long) MH_YASHY_STR_LEN.invokeExact(result);\n\
         \x20           byte[] bytes = new byte[(int) len];\n\
         \x20           for (long i = 0; i < len; i++) {\n\
         \x20               bytes[i] = (byte) (long) MH_YASHY_STR_BYTE_AT.invokeExact(result, i);\n\
         \x20           }\n\
         \x20           MH_YASHY_STR_RELEASE_VALUE.invokeExact(result);\n\
         \x20           return new String(bytes, StandardCharsets.UTF_8);\n\
         \x20       } catch (Throwable t) {\n\
         \x20           throw new RuntimeException(t);\n\
         \x20       }\n\
         \x20   }\n\n",
    );
    for export in exports {
        let name = camel(&export.yashy_name);
        let handle = panama_handle(&export.symbol);
        let params = export
            .params
            .iter()
            .map(|(pname, ty)| format!("{} {}", java_type(*ty), pname))
            .collect::<Vec<_>>()
            .join(", ");
        let mut body = String::from("        try {\n");
        let mut args: Vec<String> = Vec::new();
        let mut releases = String::new();
        for (index, (pname, ty)) in export.params.iter().enumerate() {
            match ty {
                CType::Str => {
                    body.push_str(&format!(
                        "            MemorySegment slot{index} = strFromString({pname});\n"
                    ));
                    releases.push_str(&format!(
                        "            MH_YASHY_STR_RELEASE_VALUE.invokeExact(slot{index});\n"
                    ));
                    args.push(format!("slot{index}"));
                }
                CType::Bool => args.push(format!("({pname} ? (byte) 1 : (byte) 0)")),
                CType::Ptr => args.push(format!("MemorySegment.ofAddress({pname})")),
                _ => args.push(pname.to_string()),
            }
        }
        let call_args = args.join(", ");
        match export.ret {
            CType::Void => {
                body.push_str(&format!("            {handle}.invokeExact({call_args});\n"));
                body.push_str(&releases);
                out.push_str(&format!(
                    "    public static void {name}({params}) {{\n{body}        }} catch (Throwable t) {{\n            throw new RuntimeException(t);\n        }}\n    }}\n\n"
                ));
            }
            CType::Str => {
                body.push_str(&format!(
                    "            MemorySegment result = (MemorySegment) {handle}.invokeExact({call_args});\n"
                ));
                body.push_str(&releases);
                body.push_str("            return strToString(result);\n");
                out.push_str(&format!(
                    "    public static String {name}({params}) {{\n{body}        }} catch (Throwable t) {{\n            throw new RuntimeException(t);\n        }}\n    }}\n\n"
                ));
            }
            CType::Bool => {
                body.push_str(&format!(
                    "            byte result = (byte) {handle}.invokeExact({call_args});\n"
                ));
                body.push_str(&releases);
                body.push_str("            return result != 0;\n");
                out.push_str(&format!(
                    "    public static boolean {name}({params}) {{\n{body}        }} catch (Throwable t) {{\n            throw new RuntimeException(t);\n        }}\n    }}\n\n"
                ));
            }
            CType::Ptr => {
                body.push_str(&format!(
                    "            MemorySegment result = (MemorySegment) {handle}.invokeExact({call_args});\n"
                ));
                body.push_str(&releases);
                body.push_str("            return result == null ? 0 : result.address();\n");
                out.push_str(&format!(
                    "    public static long {name}({params}) {{\n{body}        }} catch (Throwable t) {{\n            throw new RuntimeException(t);\n        }}\n    }}\n\n"
                ));
            }
            ret => {
                let cast = if ret == CType::Int { "long" } else { "double" };
                body.push_str(&format!(
                    "            {} result = ({}) {handle}.invokeExact({call_args});\n",
                    java_type(ret),
                    cast
                ));
                body.push_str(&releases);
                body.push_str("            return result;\n");
                out.push_str(&format!(
                    "    public static {} {name}({params}) {{\n{body}        }} catch (Throwable t) {{\n            throw new RuntimeException(t);\n        }}\n    }}\n\n",
                    java_type(ret)
                ));
            }
        }
    }
    out.push_str("}\n");
    if !unbridged.is_empty() {
        out.push_str("\n// Not bridged:\n");
        for name in unbridged {
            out.push_str(&format!("//   {name}\n"));
        }
    }
    out
}

fn r_c(exports: &[Export], unbridged: &[String]) -> String {
    let mut out = String::from(
        "/* Generated by `yashyc bridge --host r`. Do not edit. */\n\
         /*\n\
         Ownership: ",
    );
    out.push_str(ownership_lines());
    out.push_str(
        "\n\nBuild (from the directory holding the Yashy shared library):\n\
         \n    R CMD SHLIB yashy_bridge.c\n\
         \nWindows also links the Yashy import library, as for cgo:\n\
         `R CMD SHLIB yashy_bridge.c -L. -lmathx` with the dlltool import\n\
         library beside this file. R then loads the result with dyn.load()\n\
         and calls through yashy_bridge.R.\n\
         \n`int` crosses as an R numeric (double): exact beyond 2^53 it is\n\
         not, and neither is a result in the other direction.\n\
         */\n\
         #include <R.h>\n#include <Rinternals.h>\n#include <stdint.h>\n#include <stdbool.h>\n#include <stdlib.h>\n#include <string.h>\n\n",
    );
    out.push_str(
        "typedef struct {\n    long long refcount;\n    long long len;\n    long long cap;\n    char *data;\n    char inline_bytes[24];\n} yashy_str;\n\
         yashy_str *yashy_str_from_bytes(const unsigned char *bytes, long long len);\n\
         void yashy_str_take(yashy_str *s, yashy_str *out);\n\
         long long yashy_str_len(const yashy_str *s);\n\
         long long yashy_str_byte_at(const yashy_str *s, long long index);\n\
         void yashy_str_release_value(yashy_str *s);\n\n\
         static yashy_str bridge_stage(const char *bytes, long long len) {\n    \
         yashy_str *heap = yashy_str_from_bytes((const unsigned char *)bytes, len);\n    \
         yashy_str out;\n    yashy_str_take(heap, &out);\n    return out;\n}\n\n\
         static SEXP bridge_str_result(yashy_str result) {\n    \
         long long len = yashy_str_len(&result);\n    \
         char *buf = (char *)malloc((size_t)len + 1);\n    \
         for (long long i = 0; i < len; i++) {\n        \
         buf[i] = (char)yashy_str_byte_at(&result, i);\n    }\n    \
         buf[len] = '\\0';\n    \
         SEXP out = Rf_allocVector(STRSXP, 1);\n    \
         SET_STRING_ELT(out, 0, Rf_mkCharLenCE(buf, (int)len, CE_UTF8));\n    \
         free(buf);\n    yashy_str_release_value(&result);\n    return out;\n}\n\n",
    );
    for export in exports {
        out.push_str(&format!(
            "{} {}({});\n",
            go_c_type(export.ret),
            export.symbol,
            export
                .params
                .iter()
                .map(|(name, ty)| format!("{} {}", go_c_type(*ty), name))
                .collect::<Vec<_>>()
                .join(", "),
        ));
    }
    out.push('\n');
    for export in exports {
        out.push_str(&format!(
            "SEXP bridge_{}(SEXP a0{}) {{\n",
            export.yashy_name,
            export
                .params
                .iter()
                .skip(1)
                .enumerate()
                .map(|(index, _)| format!(", SEXP a{}", index + 1))
                .collect::<String>()
        ));
        let mut args: Vec<String> = Vec::new();
        let mut releases = String::new();
        for (index, (_, ty)) in export.params.iter().enumerate() {
            match ty {
                CType::Int => args.push(format!("(long long)Rf_asReal(a{index})")),
                CType::Bool => args.push(format!("(Rf_asLogical(a{index}) != 0)")),
                CType::Double => args.push(format!("Rf_asReal(a{index})")),
                CType::Ptr => args.push(format!("(void *)(uintptr_t)R_ExternalPtrAddr(a{index})")),
                CType::Str => {
                    out.push_str(&format!(
                        "    yashy_str slot{index} = bridge_stage(CHAR(asChar(a{index})), (long long)Rf_length(asChar(a{index})));\n"
                    ));
                    releases.push_str(&format!("    yashy_str_release_value(&slot{index});\n"));
                    args.push(format!("slot{index}"));
                }
                CType::Void => {}
            }
        }
        let call = format!("{}({})", export.symbol, args.join(", "));
        match export.ret {
            CType::Void => {
                out.push_str(&format!("    {call};\n{releases}    return R_NilValue;\n"));
            }
            CType::Str => {
                out.push_str(&format!(
                    "    yashy_str result = {call};\n{releases}    return bridge_str_result(result);\n"
                ));
            }
            CType::Int => {
                out.push_str(&format!(
                    "    long long result = {call};\n{releases}    return Rf_ScalarReal((double)result);\n"
                ));
            }
            CType::Bool => {
                out.push_str(&format!(
                    "    bool result = {call};\n{releases}    return Rf_ScalarLogical(result);\n"
                ));
            }
            CType::Double => {
                out.push_str(&format!(
                    "    double result = {call};\n{releases}    return Rf_ScalarReal(result);\n"
                ));
            }
            CType::Ptr => {
                out.push_str(&format!(
                    "    void *result = {call};\n{releases}    return R_MakeExternalPtr(result, R_NilValue, R_NilValue);\n"
                ));
            }
        }
        out.push_str("}\n\n");
    }
    if !unbridged.is_empty() {
        out.push_str("/* Not bridged:\n");
        for name in unbridged {
            out.push_str(&format!("   {name}\n"));
        }
        out.push_str(" */\n");
    }
    out
}

fn r_r(exports: &[Export], unbridged: &[String]) -> String {
    let mut out =
        String::from("# Generated by `yashyc bridge --host r`. Do not edit.\n#\n# Ownership: ");
    out.push_str(ownership_lines());
    out.push_str(
        "\n#\n# Load the compiled wrapper first (dyn.load(\"yashy_bridge.so\"),\n\
         # or the .dll R CMD SHLIB writes on Windows); each function then\n\
         # crosses through .Call.\n\n",
    );
    for export in exports {
        let params = export
            .params
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let args = export
            .params
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        out.push_str(&format!(
            "{} <- function({}) .Call(\"bridge_{}\"{});\n",
            export.yashy_name,
            params,
            export.yashy_name,
            if args.is_empty() {
                String::new()
            } else {
                format!(", {args}")
            }
        ));
    }
    if !unbridged.is_empty() {
        out.push_str("\n# Not bridged:\n");
        for name in unbridged {
            out.push_str(&format!("#   {name}\n"));
        }
    }
    out
}

fn swift_header(exports: &[Export], unbridged: &[String]) -> String {
    let mut out = String::from("/* Generated by `yashyc bridge --host swift`. Do not edit. */\n/*\n");
    out.push_str(ownership_lines());
    out.push_str(
        "\n*/\n#ifndef YASHY_BRIDGE_H\n#define YASHY_BRIDGE_H\n\n\
         #include <stdint.h>\n#include <stdbool.h>\n\n\
         typedef struct {\n    long long refcount;\n    long long len;\n    long long cap;\n    char *data;\n    char inline_bytes[24];\n} yashy_str;\n\
         yashy_str *yashy_str_from_bytes(const unsigned char *bytes, long long len);\n\
         void yashy_str_take(yashy_str *s, yashy_str *out);\n\
         long long yashy_str_len(const yashy_str *s);\n\
         long long yashy_str_byte_at(const yashy_str *s, long long index);\n\
         void yashy_str_release_value(yashy_str *s);\n\n",
    );
    for export in exports {
        out.push_str(&format!(
            "{} {}({});\n",
            go_c_type(export.ret),
            export.symbol,
            export
                .params
                .iter()
                .map(|(name, ty)| format!("{} {}", go_c_type(*ty), name))
                .collect::<Vec<_>>()
                .join(", "),
        ));
    }
    out.push_str("\n#endif\n");
    if !unbridged.is_empty() {
        out.push_str("\n/* Not bridged:\n");
        for name in unbridged {
            out.push_str(&format!("   {name}\n"));
        }
        out.push_str(" */\n");
    }
    out
}

fn swift_type(ty: CType) -> &'static str {
    match ty {
        CType::Int => "Int64",
        CType::Bool => "Bool",
        CType::Double => "Double",
        CType::Ptr => "UnsafeMutableRawPointer?",
        CType::Void => "Void",
        CType::Str => "String",
    }
}

fn swift(exports: &[Export], unbridged: &[String]) -> String {
    let mut out = String::from(
        "// Generated by `yashyc bridge --host swift`. Do not edit.\n//\n// Ownership: ",
    );
    out.push_str(ownership_lines());
    out.push_str(
        "\n//\n// Build with the Yashy bridge module beside the Yashy shared\n\
         // library, for example:\n\
         //   swiftc -Xcc -fmodule-map-file=module.modulemap \\\n\
         //       YashyBridge.swift Main.swift -L. -lmathx -o app\n\
         // (on Windows the import library stands in for -lmathx, as for cgo).\n\
         import YashyBridge\n\n\
         private func stage(_ value: String) -> yashy_str {\n\
         \x20   var bytes = Array(value.utf8)\n\
         \x20   if bytes.isEmpty {\n\
         \x20       bytes = [0]\n\
         \x20   }\n\
         \x20   let heap = bytes.withUnsafeBufferPointer {\n\
         \x20       yashy_str_from_bytes($0.baseAddress, Int64(value.utf8.count))\n\
         \x20   }\n\
         \x20   var slot = yashy_str()\n\
         \x20   yashy_str_take(heap, &slot)\n\
         \x20   return slot\n\
         }\n\n\
         private func unstage(_ value: yashy_str) -> String {\n\
         \x20   var value = value\n\
         \x20   let len = Int(yashy_str_len(&value))\n\
         \x20   var bytes = [UInt8]()\n\
         \x20   bytes.reserveCapacity(len)\n\
         \x20   for index in 0..<len {\n\
         \x20       bytes.append(UInt8(truncatingIfNeeded: yashy_str_byte_at(&value, Int64(index))))\n\
         \x20   }\n\
         \x20   yashy_str_release_value(&value)\n\
         \x20   return String(decoding: bytes, as: UTF8.self)\n\
         }\n\n",
    );
    for export in exports {
        let params = export
            .params
            .iter()
            .map(|(name, ty)| format!("_ {}: {}", name, swift_type(*ty)))
            .collect::<Vec<_>>()
            .join(", ");
        let mut body = String::new();
        let mut args: Vec<String> = Vec::new();
        let mut slots: Vec<String> = Vec::new();
        for (index, (name, ty)) in export.params.iter().enumerate() {
            match ty {
                CType::Str => {
                    body.push_str(&format!("    var slot{index} = stage({name})\n"));
                    slots.push(format!("slot{index}"));
                    args.push(format!("slot{index}"));
                }
                _ => args.push(name.to_string()),
            }
        }
        let call = format!("{}({})", export.symbol, args.join(", "));
        let releases = slots
            .iter()
            .map(|slot| format!("    yashy_str_release_value(&{slot})\n"))
            .collect::<String>();
        match export.ret {
            CType::Void => {
                out.push_str(&format!(
                    "public func {}({}) {{\n{body}    {call}\n{releases}}}\n\n",
                    camel(&export.yashy_name), params
                ));
            }
            CType::Str => {
                out.push_str(&format!(
                    "public func {}({}) -> String {{\n{body}    let result = {call}\n{releases}    return unstage(result)\n}}\n\n",
                    camel(&export.yashy_name), params
                ));
            }
            ret => {
                out.push_str(&format!(
                    "public func {}({}) -> {} {{\n{body}    let result = {call}\n{releases}    return result\n}}\n\n",
                    camel(&export.yashy_name),
                    params,
                    swift_type(ret)
                ));
            }
        }
    }
    if !unbridged.is_empty() {
        out.push_str("// Not bridged:\n");
        for name in unbridged {
            out.push_str(&format!("//   {name}\n"));
        }
    }
    out
}

fn lua_c(exports: &[Export], unbridged: &[String]) -> String {
    let mut out = String::from(
        "/* Generated by `yashyc bridge --host lua`. Do not edit. */\n\
         /*\n\
         Ownership: ",
    );
    out.push_str(ownership_lines());
    out.push_str(
        "\n\nBuild (from the directory holding the Yashy shared library):\n\
         \n    cc -shared -fPIC -I\"<lua-include>\" yashy_bridge_lua.c \\\n        -L. -lmathx -o yashy_bridge.so\n\
         \nWindows links Lua's import library the same way and names the\n\
         output yashy_bridge.dll. Lua then loads it with\n\
         require \"yashy_bridge\".\n\
         */\n\
         #include <lua.h>\n#include <lauxlib.h>\n#include <stdint.h>\n#include <stdbool.h>\n#include <stdlib.h>\n\n",
    );
    out.push_str(
        "typedef struct {\n    long long refcount;\n    long long len;\n    long long cap;\n    char *data;\n    char inline_bytes[24];\n} yashy_str;\n\
         yashy_str *yashy_str_from_bytes(const unsigned char *bytes, long long len);\n\
         void yashy_str_take(yashy_str *s, yashy_str *out);\n\
         long long yashy_str_len(const yashy_str *s);\n\
         long long yashy_str_byte_at(const yashy_str *s, long long index);\n\
         void yashy_str_release_value(yashy_str *s);\n\n",
    );
    for export in exports {
        out.push_str(&format!(
            "{} {}({});\n",
            go_c_type(export.ret),
            export.symbol,
            export
                .params
                .iter()
                .map(|(name, ty)| format!("{} {}", go_c_type(*ty), name))
                .collect::<Vec<_>>()
                .join(", "),
        ));
    }
    out.push('\n');
    for export in exports {
        out.push_str(&format!(
            "static int bridge_{}(lua_State *L) {{\n",
            export.yashy_name
        ));
        let mut args = Vec::new();
        let mut slots: Vec<String> = Vec::new();
        for (index, (_, ty)) in export.params.iter().enumerate() {
            let place = index + 1;
            let var = format!("a{index}");
            match ty {
                CType::Int => {
                    out.push_str(&format!(
                        "    lua_Integer {var} = luaL_checkinteger(L, {place});\n"
                    ));
                    args.push(format!("(int64_t){var}"));
                }
                CType::Bool => {
                    out.push_str(&format!(
                        "    int {var};\n    \
                         if (lua_isboolean(L, {place})) {{\n        \
                         {var} = lua_toboolean(L, {place});\n    \
                         }} else if (lua_isinteger(L, {place})) {{\n        \
                         {var} = lua_tointeger(L, {place}) != 0;\n    \
                         }} else {{\n        \
                         return luaL_argerror(L, {place}, \"boolean expected\");\n    \
                         }}\n"
                    ));
                    args.push(format!("(bool){var}"));
                }
                CType::Double => {
                    out.push_str(&format!(
                        "    lua_Number {var} = luaL_checknumber(L, {place});\n"
                    ));
                    args.push(format!("(double){var}"));
                }
                CType::Ptr => {
                    out.push_str(&format!("    void *{var} = lua_touserdata(L, {place});\n"));
                    args.push(var);
                }
                CType::Str => {
                    out.push_str(&format!(
                        "    size_t {var}_len;\n    \
                         const char *{var}_chars = luaL_checklstring(L, {place}, &{var}_len);\n    \
                         yashy_str *{var}_heap = yashy_str_from_bytes(\n        \
                         (const unsigned char *){var}_chars, (long long){var}_len);\n    \
                         yashy_str {var}_slot;\n    \
                         yashy_str_take({var}_heap, &{var}_slot);\n"
                    ));
                    slots.push(format!("{var}_slot"));
                    args.push(format!("{var}_slot"));
                }
                CType::Void => args.push(String::new()),
            }
        }
        let call = format!("{}({})", export.symbol, args.join(", "));
        let releases = slots
            .iter()
            .map(|slot| format!("    yashy_str_release_value(&{slot});\n"))
            .collect::<String>();
        match export.ret {
            CType::Void => out.push_str(&format!("    {call};\n{releases}    return 0;\n}}\n\n")),
            CType::Str => out.push_str(&format!(
                "    yashy_str result = {call};\n{releases}    \
                     long long len = yashy_str_len(&result);\n    \
                     char *buf = (char *)malloc((size_t)len + 1);\n    \
                     for (long long i = 0; i < len; i++) {{\n        \
                     buf[i] = (char)yashy_str_byte_at(&result, i);\n    \
                     }}\n    \
                     lua_pushlstring(L, buf, (size_t)len);\n    \
                     free(buf);\n    \
                     yashy_str_release_value(&result);\n    \
                     return 1;\n}}\n\n"
            )),
            CType::Int => out.push_str(&format!(
                "    int64_t result = {call};\n{releases}    \
                 lua_pushinteger(L, (lua_Integer)result);\n    return 1;\n}}\n\n"
            )),
            CType::Bool => out.push_str(&format!(
                "    bool result = {call};\n{releases}    \
                 lua_pushboolean(L, result);\n    return 1;\n}}\n\n"
            )),
            CType::Double => out.push_str(&format!(
                "    double result = {call};\n{releases}    \
                 lua_pushnumber(L, (lua_Number)result);\n    return 1;\n}}\n\n"
            )),
            CType::Ptr => out.push_str(&format!(
                "    void *result = {call};\n{releases}    \
                 lua_pushlightuserdata(L, result);\n    return 1;\n}}\n\n"
            )),
        }
    }
    out.push_str("static const luaL_Reg bridge_fns[] = {\n");
    for export in exports {
        out.push_str(&format!(
            "    {{\"{}\", bridge_{}}},\n",
            export.yashy_name, export.yashy_name
        ));
    }
    out.push_str(
        "    {NULL, NULL}\n};\n\n\
         #if defined(_WIN32)\n\
         __declspec(dllexport)\n\
         #endif\n\
         int luaopen_yashy_bridge(lua_State *L) {\n    \
         luaL_newlib(L, bridge_fns);\n    \
         return 1;\n}\n",
    );
    if !unbridged.is_empty() {
        out.push_str("\n/* Not bridged:\n");
        for name in unbridged {
            out.push_str(&format!("   {name}\n"));
        }
        out.push_str(" */\n");
    }
    out
}

fn node_js(exports: &[Export], unbridged: &[String]) -> String {
    let mut out = String::from(
        "// Generated by `yashyc bridge --host node`. Do not edit.\n\
         //\n\
         // Ownership: ",
    );
    out.push_str(ownership_lines());
    out.push_str(
        "\n//\n\
         // Types: `int` crosses as a BigInt both ways, `bool` as a JS boolean\n\
         // (the FFI layer itself carries 0/1), `double` as a number and a raw\n\
         // pointer as whatever the caller hands the FFI layer.\n\
         const { dlopen } = require('node:ffi');\n\n\
         function load(path) {\n  \
         const { lib, functions } = dlopen(path, {\n",
    );
    for export in exports {
        out.push_str(&format!(
            "    {}: {{ arguments: [{}], return: '{}' }},\n",
            export.symbol,
            export
                .params
                .iter()
                .map(|(_, ty)| format!("'{}'", node_type(*ty)))
                .collect::<Vec<_>>()
                .join(", "),
            node_type(export.ret),
        ));
    }
    out.push_str("  });\n  return {\n");
    for export in exports {
        let args = export
            .params
            .iter()
            .map(|(name, ty)| node_to_ffi(name, *ty))
            .collect::<Vec<_>>()
            .join(", ");
        let call = format!("functions.{}({})", export.symbol, args);
        let params = export
            .params
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let body = node_from_ffi(export.ret, &call);
        out.push_str(&format!(
            "    {}({}) {{ return {}; }},\n",
            camel(&export.yashy_name),
            params,
            body,
        ));
    }
    out.push_str("    close() { lib.close(); },\n  };\n}\n\nmodule.exports = { load };\n");
    if !unbridged.is_empty() {
        out.push_str("\n// Not bridged:\n");
        for name in unbridged {
            out.push_str(&format!("//   {name}\n"));
        }
    }
    out
}

fn node_type(ty: CType) -> &'static str {
    match ty {
        CType::Int => "int64",
        CType::Bool => "bool",
        CType::Double => "double",
        CType::Ptr => "pointer",
        CType::Void => "void",
        CType::Str => "pointer",
    }
}

fn node_to_ffi(name: &str, ty: CType) -> String {
    match ty {
        CType::Int => format!("BigInt({name})"),
        CType::Bool => format!("({name} ? 1 : 0)"),
        CType::Double | CType::Ptr => name.to_string(),
        CType::Void | CType::Str => name.to_string(),
    }
}

fn node_from_ffi(ty: CType, call: &str) -> String {
    match ty {
        CType::Bool => format!("({call}) !== 0"),
        _ => call.to_string(),
    }
}

fn php(exports: &[Export], unbridged: &[String]) -> String {
    let mut out = String::from(
        "<?php\n\
         // Generated by `yashyc bridge --host php`. Do not edit.\n\
         //\n\
         // Ownership: ",
    );
    out.push_str(ownership_lines());
    out.push_str(
        "\n//\n\
         // Run with ext-ffi enabled (`php -dextension=ffi` where it is not\n\
         // loaded by default). Bool results arrive as 0/1 from C and are\n\
         // widened to PHP booleans here.\n\
         final class YashyBridge\n{\n    \
         private FFI $ffi;\n\n    \
         private function __construct(FFI $ffi)\n    {\n        $this->ffi = $ffi;\n    }\n\n    \
         public static function load(string $path): self\n    {\n        $ffi = FFI::cdef(\n            \"",
    );
    let has_strings = exports.iter().any(|export| {
        export.ret == CType::Str || export.params.iter().any(|(_, ty)| *ty == CType::Str)
    });
    let mut decls = String::new();
    if has_strings {
        decls.push_str(
            "typedef struct { long long refcount; long long len; long long cap; char *data; char inline_bytes[24]; } yashy_str; \
             yashy_str *yashy_str_from_bytes(const char *bytes, long long len); \
             void yashy_str_take(yashy_str *s, yashy_str *out); \
             long long yashy_str_len(const yashy_str *s); \
             long long yashy_str_byte_at(const yashy_str *s, long long index); \
             void yashy_str_release_value(yashy_str *s); ",
        );
    }
    decls.push_str(
        &exports
            .iter()
            .map(|export| {
                format!(
                    "{} {}({});",
                    php_c_type(export.ret),
                    export.symbol,
                    export
                        .params
                        .iter()
                        .map(|(_, ty)| php_c_type(*ty).to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })
            .collect::<Vec<_>>()
            .join(" "),
    );
    out.push_str(&decls);
    out.push_str("\",\n            $path\n        );\n        return new self($ffi);\n    }\n");
    if has_strings {
        out.push_str(
            "\n    private function fromRuntimeString(string $value): FFI\\CData\n    {\n        \
             $heap = $this->ffi->yashy_str_from_bytes($value, strlen($value));\n        \
             $slot = $this->ffi->new('yashy_str');\n        \
             $this->ffi->yashy_str_take($heap, FFI::addr($slot));\n        \
             return $slot;\n    }\n\n    \
             private function toRuntimeString(FFI\\CData $slot): string\n    {\n        \
             $len = $this->ffi->yashy_str_len(FFI::addr($slot));\n        \
             $out = '';\n        \
             for ($i = 0; $i < $len; $i++) {\n            \
             $out .= chr($this->ffi->yashy_str_byte_at(FFI::addr($slot), $i));\n        \
             }\n        \
             $this->ffi->yashy_str_release_value(FFI::addr($slot));\n        \
             return $out;\n    }\n",
        );
    }
    for export in exports {
        let params = export
            .params
            .iter()
            .map(|(name, ty)| format!("{} ${}", php_type(*ty), name))
            .collect::<Vec<_>>()
            .join(", ");
        let touches_strings =
            export.ret == CType::Str || export.params.iter().any(|(_, ty)| *ty == CType::Str);
        if touches_strings {
            let mut body = String::new();
            let mut args: Vec<String> = Vec::new();
            let mut slots: Vec<String> = Vec::new();
            for (index, (name, ty)) in export.params.iter().enumerate() {
                match ty {
                    CType::Str => {
                        body.push_str(&format!(
                            "        $slot{index} = $this->fromRuntimeString(${name});\n"
                        ));
                        slots.push(format!("$slot{index}"));
                        args.push(format!("$slot{index}"));
                    }
                    _ => args.push(format!("${name}")),
                }
            }
            let call = format!("$this->ffi->{}({})", export.symbol, args.join(", "));
            let releases = slots
                .iter()
                .map(|slot| {
                    format!("        $this->ffi->yashy_str_release_value(FFI::addr({slot}));\n")
                })
                .collect::<String>();
            match export.ret {
                CType::Void => {
                    body.push_str(&format!("        {call};\n{releases}"));
                    out.push_str(&format!(
                        "\n    public function {}({}): void\n    {{\n{body}    }}\n",
                        camel(&export.yashy_name),
                        params,
                    ));
                }
                CType::Str => {
                    body.push_str(&format!(
                        "        $result = {call};\n{releases}        return $this->toRuntimeString($result);\n"
                    ));
                    out.push_str(&format!(
                        "\n    public function {}({}): string\n    {{\n{body}    }}\n",
                        camel(&export.yashy_name),
                        params,
                    ));
                }
                CType::Bool => {
                    body.push_str(&format!(
                        "        $result = {call};\n{releases}        return $result !== 0;\n"
                    ));
                    out.push_str(&format!(
                        "\n    public function {}({}): bool\n    {{\n{body}    }}\n",
                        camel(&export.yashy_name),
                        params,
                    ));
                }
                ret => {
                    body.push_str(&format!(
                        "        $result = {call};\n{releases}        return $result;\n"
                    ));
                    out.push_str(&format!(
                        "\n    public function {}({}): {}\n    {{\n{body}    }}\n",
                        camel(&export.yashy_name),
                        params,
                        php_type(ret),
                    ));
                }
            }
            continue;
        }
        let args = export
            .params
            .iter()
            .map(|(name, _)| format!("${name}"))
            .collect::<Vec<_>>()
            .join(", ");
        let call = format!("$this->ffi->{}({})", export.symbol, args);
        match export.ret {
            CType::Void => out.push_str(&format!(
                "\n    public function {}({}): void\n    {{\n        {};\n    }}\n",
                camel(&export.yashy_name),
                params,
                call,
            )),
            CType::Bool => out.push_str(&format!(
                "\n    public function {}({}): bool\n    {{\n        return {} !== 0;\n    }}\n",
                camel(&export.yashy_name),
                params,
                call,
            )),
            ret => out.push_str(&format!(
                "\n    public function {}({}): {}\n    {{\n        return {};\n    }}\n",
                camel(&export.yashy_name),
                params,
                php_type(ret),
                call,
            )),
        }
    }
    out.push_str("}\n");
    if !unbridged.is_empty() {
        out.push_str("\n// Not bridged:\n");
        for name in unbridged {
            out.push_str(&format!("//   {name}\n"));
        }
    }
    out
}

fn php_c_type(ty: CType) -> &'static str {
    match ty {
        CType::Int => "long long",
        CType::Bool => "_Bool",
        CType::Double => "double",
        CType::Ptr => "void *",
        CType::Void => "void",
        CType::Str => "yashy_str",
    }
}

fn php_type(ty: CType) -> &'static str {
    match ty {
        CType::Int => "int",
        CType::Bool => "bool",
        CType::Double => "float",
        CType::Ptr => "\\FFI\\CData",
        CType::Void => "void",
        CType::Str => "string",
    }
}

fn java_type(ty: CType) -> &'static str {
    match ty {
        CType::Int => "long",
        CType::Bool => "boolean",
        CType::Double => "double",
        CType::Ptr => "long",
        CType::Void => "void",
        CType::Str => "String",
    }
}

fn jni_type(ty: CType) -> &'static str {
    match ty {
        CType::Int => "jlong",
        CType::Bool => "jboolean",
        CType::Double => "jdouble",
        CType::Ptr => "jlong",
        CType::Void => "void",
        CType::Str => "jstring",
    }
}

fn jni_to_c(name: &str, ty: CType) -> String {
    match ty {
        CType::Int => format!("(int64_t){name}"),
        CType::Bool => format!("(bool){name}"),
        CType::Double => format!("(double){name}"),
        CType::Ptr => format!("(void *)(uintptr_t){name}"),
        CType::Void | CType::Str => name.to_string(),
    }
}

fn jni_from_c(ty: CType) -> String {
    match ty {
        CType::Int => "(jlong)".to_string(),
        CType::Bool => "(jboolean)".to_string(),
        CType::Double => "(jdouble)".to_string(),
        CType::Ptr => "(jlong)(uintptr_t)".to_string(),
        CType::Void | CType::Str => String::new(),
    }
}

fn camel(name: &str) -> String {
    let pascal = pascal(name);
    let mut chars = pascal.chars();
    match chars.next() {
        Some(first) => first.to_lowercase().collect::<String>() + chars.as_str(),
        None => pascal,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_parsing_names_the_supported_set() {
        assert_eq!(Host::parse("ruby"), Ok(Host::Ruby));
        assert_eq!(Host::parse("go"), Ok(Host::Go));
        assert_eq!(Host::parse("csharp"), Ok(Host::DotNet));
        assert_eq!(Host::parse("java"), Ok(Host::Java));
        assert_eq!(Host::parse("panama"), Ok(Host::Panama));
        assert_eq!(Host::parse("ffm"), Ok(Host::Panama));
        assert_eq!(Host::parse("r"), Ok(Host::R));
        assert_eq!(Host::parse("swift"), Ok(Host::Swift));
        assert_eq!(Host::parse("lua"), Ok(Host::Lua));
        assert_eq!(Host::parse("node"), Ok(Host::Node));
        assert_eq!(Host::parse("js"), Ok(Host::Node));
        assert_eq!(Host::parse("php"), Ok(Host::Php));
        let error = Host::parse("python").unwrap_err();
        assert!(error.contains("ruby"), "{error}");
    }

    #[test]
    fn pascal_keeps_a_single_word() {
        assert_eq!(pascal("twice"), "Twice");
        assert_eq!(pascal("is_ready"), "IsReady");
        assert_eq!(camel("twice"), "twice");
        assert_eq!(camel("is_even"), "isEven");
    }
}
