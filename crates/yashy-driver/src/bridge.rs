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
//! The three renderers that ship are the ones whose hosts this checkout can
//! actually run: Ruby (Fiddle), Go (cgo) and .NET (P/Invoke). A host whose glue
//! is not generated here stays a named exception in `docs/interop-matrix.md`.

use std::collections::BTreeSet;

use yashy_hir::hir::HirProgram;

use crate::c_header_emit::{exports, CType, Export};

/// A host language with a generated bridge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Host {
    Ruby,
    Go,
    DotNet,
}

impl Host {
    /// The `--host` spelling.
    pub fn name(self) -> &'static str {
        match self {
            Host::Ruby => "ruby",
            Host::Go => "go",
            Host::DotNet => "dotnet",
        }
    }

    /// The hosts this build can generate.
    pub const ALL: &'static [Host] = &[Host::Ruby, Host::Go, Host::DotNet];

    /// Parse a `--host` value, or name the supported set.
    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "ruby" => Ok(Host::Ruby),
            "go" => Ok(Host::Go),
            "dotnet" | "csharp" => Ok(Host::DotNet),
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
/// from the generated directory; .NET passes it to `DllImport`. The default is
/// the stem a plain `yashyc build --emit=cdylib` writes for `lib.ya`.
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
        if scalar(&export) {
            bridged.push(export);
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
    };
    Bridge {
        host,
        files,
        unbridged,
    }
}

/// Whether every parameter and the result fit the scalar ABI.
///
/// A `void` parameter has no host spelling (the C header writes `void name`,
/// which is not a value), so only the result may be void.
fn scalar(export: &Export) -> bool {
    export.ret != CType::Str
        && export
            .params
            .iter()
            .all(|(_, ty)| matches!(ty, CType::Int | CType::Bool | CType::Double | CType::Ptr))
}

/// The ownership sentence every generated file carries.
fn ownership_lines() -> &'static str {
    "A pointer parameter is borrowed for the call; a pointer result is borrowed and ownership stays in Yashy. A function that takes or returns a string is listed as unbridged below, because a string crosses as a by-value `yashy_str` record and this bridge does not copy that layout."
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
    if exports
        .iter()
        .any(|export| export.params.iter().any(|(_, ty)| *ty == CType::Ptr))
    {
        out.push_str("import \"unsafe\"\n");
    }
    out.push('\n');
    for export in exports {
        let params = export
            .params
            .iter()
            .map(|(name, ty)| format!("{} {}", go_name(name), go_type(*ty)))
            .collect::<Vec<_>>()
            .join(", ");
        let args = export
            .params
            .iter()
            .map(|(name, ty)| go_cast(name, *ty))
            .collect::<Vec<_>>()
            .join(", ");
        match export.ret {
            CType::Void => out.push_str(&format!(
                "func {}({params}) {{\n\tC.{}({args})\n}}\n\n",
                pascal(&export.yashy_name),
                export.symbol,
            )),
            ret => out.push_str(&format!(
                "func {}({params}) {} {{\n\treturn {}(C.{}({args}))\n}}\n\n",
                pascal(&export.yashy_name),
                go_type(ret),
                go_type(ret),
                export.symbol,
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
        CType::Str => "void *",
    }
}

fn go_type(ty: CType) -> &'static str {
    match ty {
        CType::Int => "int64",
        CType::Bool => "bool",
        CType::Double => "float64",
        CType::Ptr => "unsafe.Pointer",
        CType::Void => "",
        CType::Str => "unsafe.Pointer",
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
    let mut out = String::from(
        "// Generated by `yashyc bridge --host dotnet`. Do not edit.\n\
         //\n\
         // Ownership: ",
    );
    out.push_str(ownership_lines());
    out.push_str(
        "\nusing System;\nusing System.Runtime.InteropServices;\n\n\
         public static class YashyBridge\n{\n",
    );
    out.push_str(&format!(
        "    private const string Library = \"{library}\";\n\n"
    ));
    for export in exports {
        // C's `bool` is one byte; P/Invoke's default `bool` marshalling is a
        // four-byte Win32 `BOOL`, so every bool must say `UnmanagedType.I1`.
        let ret_attribute = if export.ret == CType::Bool {
            "[return: MarshalAs(UnmanagedType.I1)] "
        } else {
            ""
        };
        out.push_str(&format!(
            "    [DllImport(Library, EntryPoint = \"{}\")]\n    {}public static extern {} {}({});\n\n",
            export.symbol,
            ret_attribute,
            dotnet_type(export.ret),
            pascal(&export.yashy_name),
            export
                .params
                .iter()
                .map(|(name, ty)| dotnet_param(name, *ty))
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

fn dotnet_type(ty: CType) -> &'static str {
    match ty {
        CType::Int => "long",
        CType::Bool => "bool",
        CType::Double => "double",
        CType::Ptr => "IntPtr",
        CType::Void => "void",
        CType::Str => "IntPtr",
    }
}

fn dotnet_param(name: &str, ty: CType) -> String {
    match ty {
        CType::Bool => format!("[MarshalAs(UnmanagedType.I1)] bool {}", pascal(name)),
        _ => format!("{} {}", dotnet_type(ty), pascal(name)),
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
        let error = Host::parse("java").unwrap_err();
        assert!(error.contains("ruby"), "{error}");
    }

    #[test]
    fn pascal_keeps_a_single_word() {
        assert_eq!(pascal("twice"), "Twice");
        assert_eq!(pascal("is_ready"), "IsReady");
    }
}
