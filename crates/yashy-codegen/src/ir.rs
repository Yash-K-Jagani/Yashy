//! The LLVM-level type mapping.
//!
//! One direction only: a checked [`TypeKind`] to the LLVM IR type that
//! represents it. The mapping is pinned by tests because a mismatch here is
//! an ABI break against the C runtime (ledger L1): the runtime's
//! `yashy_print_i64` takes an `i64`, and codegen that emitted `i32` would
//! link cleanly and print garbage.

use yashy_sema::TypeKind;

use crate::module::VariantRepr;

/// The LLVM symbol for a Yashy function.
///
/// A Yashy function and a C library function can share a name: `rename`,
/// `copy`, `free`, `strlen` and `time` are all library names a program may
/// reasonably use for its own function. The linker binds symbols by name, so
/// a program that defined `fn rename` would take the C library's `rename`
/// away from the runtime: the runtime's own calls would call the program's
/// function instead, with the wrong signature, and the program would crash
/// inside the library rather than at its own call. Every Yashy function
/// therefore carries a prefix that no C library symbol has.
///
/// Two names need no prefix. `main` is the C entry point the operating system
/// calls, so its name is part of the platform's contract, and a recursive
/// `main` still resolves to it. A qualified name -- a method's `Type.method` --
/// already carries a `.`, which a C identifier cannot hold, so it cannot
/// collide with a library symbol.
pub fn fn_symbol(name: &str) -> String {
    if name == "main" || name.contains('.') {
        return name.to_string();
    }
    format!("yashy_fn_{name}")
}

/// The LLVM IR type for a checked Yashy type.
///
/// The five primitive cases are the whole M0–M2 mapping:
/// `i64`, `double`, `i1`, the `%yashy_str` shape for `Str`, and `void` for
/// unit. `Never` is `void` too — a diverging expression produces no value.
///
/// Compound types (`Option`, `Result`, structs, enums, functions) do not
/// have a representation yet: Tasks 11–12 add it. Until then they map to
/// `void` so a program that reaches codegen with one fails loudly at the IR
/// level rather than being silently miscompiled — no accepted M0–M2 program
/// can produce a value of those types through the literal paths this task
/// covers.
pub fn llvm_type_string(t: &TypeKind) -> String {
    match t {
        TypeKind::I64 => "i64".to_string(),
        TypeKind::F64 => "double".to_string(),
        TypeKind::Bool => "i1".to_string(),
        // A char is one byte with no valid bit patterns outside 0..=255, and
        // `i8` is the integer that size. Whether the comparison is signed is
        // decided by the predicate at the comparison, not by this type.
        TypeKind::Char => "i8".to_string(),
        TypeKind::Str => "{ i32, i32, i8* }".to_string(),
        TypeKind::Unit | TypeKind::Never => "void".to_string(),
        // Every pointer is `i8*` under LLVM's opaque pointers: the pointee type
        // exists in Yashy's checker (a `*mut i64` is not a `*mut f64`) but not
        // in the IR, which is why `llvm_type_string` ignores the inner type.
        TypeKind::Ptr(_) | TypeKind::CPtr(_) => "i8*".to_string(),
        // A map value is the runtime's opaque table pointer.
        TypeKind::Map(_, _) => "i8*".to_string(),
        // Mutex and channel handles are runtime pointers with no visible
        // fields either.
        TypeKind::Mutex | TypeKind::Channel(_) => "i8*".to_string(),
        // A task handle is a frame pointer plus an executor handle: one word.
        TypeKind::Task(_) => "i8*".to_string(),
        TypeKind::CInt(width) | TypeKind::CUInt(width) => match width {
            8 => "i8".to_string(),
            16 => "i16".to_string(),
            32 => "i32".to_string(),
            // 64 and anything the checker never constructs: `i64` is the only
            // width left that Yashy can represent, and a silent fallback keeps
            // a bad width from becoming an LLVM parse error.
            _ => "i64".to_string(),
        },
        TypeKind::CFloat(32) => "float".to_string(),
        TypeKind::CFloat(_) => "double".to_string(),
        TypeKind::CSize => "i64".to_string(),
        TypeKind::CVoid => "void".to_string(),
        TypeKind::Slice(_) => "{ i8*, i64, i64 }".to_string(),
        TypeKind::FixedArray(element, length) => {
            format!("[{} x {}]", length, llvm_type_string(&element.kind))
        }
        TypeKind::View(_) => "{ i8*, i64 }".to_string(),
        TypeKind::Tuple(elements) => {
            let fields: Vec<String> = elements
                .iter()
                .map(|element| llvm_type_string(&element.kind))
                .collect();
            format!("{{ {} }}", fields.join(", "))
        }
        // Every function value is a code pointer plus an environment pointer.
        // A non-capturing function leaves the environment null; a closure will
        // put a retained environment there.
        TypeKind::Func(_, _) => "{ i8*, i8* }".to_string(),
        TypeKind::Option(_) | TypeKind::Result(_, _) | TypeKind::Struct(_) | TypeKind::Enum(_) => {
            "void".to_string()
        }
    }
}

/// The LLVM representation of a **value** of type `t` at M0–M2.
///
/// This differs from [`llvm_type_string`] in exactly two places, both
/// deliberate:
///
/// - `Str` is `i8*`: its data pointer. L4 pins Str as "an opaque literal
///   with no operations" until M3, and the M0–M2 runtime takes `i8*` (the
///   `%yashy_str` shape exists in the header but nothing constructs one
///   yet). M3 switches values to `%yashy_str` in a golden-regenerating
///   boundary.
/// - `Option` and `Result` are tagged structs. `Option[T]` is
///   `{ i8, repr(T) }` (tag: `None` = 0, `Some` = 1). `Result[T, E]` is
///   `{ i8, repr(T), repr(E) }` — two payload fields, one per variant, so
///   both halves keep their own representation with no bit-punning; the
///   matching arm reads field 1 (`Ok`, tag 0) or field 2 (`Err`, tag 1).
///
/// A struct renders as its named `%struct.Name` type and a user enum as its
/// named `%enum.Name` type; both definitions are emitted once per module from
/// the declarations, so the body only ever names them.
pub fn repr_type(t: &TypeKind) -> String {
    match t {
        TypeKind::Str => "%yashy_str".to_string(),
        TypeKind::Option(inner) => {
            if option_is_niche(t) {
                field_repr(&inner.kind)
            } else {
                format!("{{ i8, {} }}", field_repr(&inner.kind))
            }
        }
        TypeKind::Result(ok, err) => {
            format!(
                "{{ i8, {}, {} }}",
                field_repr(&ok.kind),
                field_repr(&err.kind)
            )
        }
        TypeKind::Struct(name) => format!("%struct.{name}"),
        TypeKind::Enum(name) => format!("%enum.{name}"),
        TypeKind::Func(_, _) => "{ i8*, i8* }".to_string(),
        // A fixed array is an LLVM aggregate with no indirection: the elements
        // live where the value does, so a local of this type is its own
        // storage and there is nothing to free.
        TypeKind::FixedArray(element, length) => {
            format!("[{} x {}]", length, field_repr(&element.kind))
        }
        // A tuple is an LLVM literal struct: the elements live where the value
        // does, in order, and position is part of the type. LLVM names the
        // struct by its field list, so two elements of the same type in the
        // same order are the same struct -- which is exactly tuple equality.
        TypeKind::Tuple(elements) => {
            let fields: Vec<String> = elements.iter().map(|e| field_repr(&e.kind)).collect();
            format!("{{ {} }}", fields.join(", "))
        }
        // A view is a pointer and a length. The pointer names the first element
        // the view covers, so the length is the only other thing it needs.
        TypeKind::View(_) => "{ i8*, i64 }".to_string(),
        TypeKind::Slice(_) => "{ i8*, i64, i64 }".to_string(),
        TypeKind::Map(_, _) => "i8*".to_string(),
        other => llvm_type_string(other),
    }
}

/// The representation of a value in an aggregate **field**.
///
/// It differs from [`repr_type`] in one place: `void` has no representation,
/// and a field of that type is spelled `{}` (LLVM's empty struct). A top-level
/// `void` stays `void`, because that is how a function that returns nothing is
/// declared and how the backend recognises "no value" -- so the substitution
/// happens here, in field position, rather than in [`repr_type`] itself.
///
/// `Result[void, io.Error]` is the case that needs it: the `Ok` half carries
/// nothing, but the aggregate still needs a field there.
pub fn field_repr(t: &TypeKind) -> String {
    if matches!(t, TypeKind::Unit) {
        "{}".to_string()
    } else {
        repr_type(t)
    }
}

/// The alignment LLVM gives a value of `kind`, for the types a tuple may hold.
///
/// A scalar's size is its alignment, but a tuple's is not: `{ i64, i1 }` is 16
/// bytes and 8-byte aligned. Deriving it from the size would align a nested
/// tuple to 16 and make the outer size wrong.
fn alignment_of(kind: &TypeKind) -> u64 {
    match kind {
        TypeKind::Tuple(elements) => elements
            .iter()
            .map(|element| alignment_of(&element.kind))
            .max()
            .unwrap_or(1),
        TypeKind::Bool | TypeKind::Char | TypeKind::CInt(8) | TypeKind::CUInt(8) => 1,
        TypeKind::CInt(16) | TypeKind::CUInt(16) => 2,
        TypeKind::CInt(32) | TypeKind::CUInt(32) | TypeKind::CFloat(32) => 4,
        other => size_of(other).max(1),
    }
}

/// The number of bytes one value of `kind` occupies in memory.
///
/// This is the stride a slice uses for its elements and the size the literal
/// allocates. Scalars, strings, pointers and other slices are exact. `Option`,
/// `Result`, structs and enums fall back to one machine word: their real layout
/// needs the declaration table (an `Option[i64]` is two words, a struct is the
/// sum of its fields under LLVM's alignment rules), and M6's programs only slice
/// `i64`, `string` and other slices. A slice of a declared type needs that
/// layout work and is recorded as a limitation rather than silently sized
/// wrong in a test.
pub fn size_of(kind: &TypeKind) -> u64 {
    match kind {
        TypeKind::Bool | TypeKind::Char | TypeKind::CInt(8) | TypeKind::CUInt(8) => 1,
        TypeKind::CInt(16) | TypeKind::CUInt(16) => 2,
        TypeKind::CInt(32) | TypeKind::CUInt(32) | TypeKind::CFloat(32) => 4,
        TypeKind::I64
        | TypeKind::F64
        | TypeKind::CSize
        | TypeKind::CFloat(_)
        | TypeKind::Ptr(_)
        | TypeKind::CPtr(_)
        | TypeKind::Map(_, _)
        | TypeKind::Mutex
        | TypeKind::Task(_)
        | TypeKind::Channel(_) => 8,
        // A `string` is the 56-byte header by value in slices and structs.
        TypeKind::Str => 56,
        TypeKind::Slice(_) => 24,
        // The elements are laid out end to end and each is a whole number of
        // its own alignment, so the size is length times element size. The
        // checker only lets a fixed array hold the built-in value types, whose
        // sizes this function knows exactly.
        TypeKind::FixedArray(element, length) => {
            size_of(&element.kind).saturating_mul(u64::try_from(*length).unwrap_or(u64::MAX))
        }
        TypeKind::View(_) => 16,
        // LLVM lays out a struct by aligning each field to its own alignment
        // and rounding the whole to the largest one. A tuple's elements are
        // scalars and other tuples, so both numbers are reproducible here.
        TypeKind::Tuple(elements) => {
            let mut size = 0u64;
            let mut alignment = 1u64;
            for element in elements {
                let element_size = size_of(&element.kind);
                let element_align = alignment_of(&element.kind);
                size = size.div_ceil(element_align) * element_align;
                size = size.saturating_add(element_size);
                alignment = alignment.max(element_align);
            }
            size.div_ceil(alignment) * alignment
        }
        TypeKind::Func(_, _) => 16,
        TypeKind::Option(_) | TypeKind::Result(_, _) | TypeKind::Struct(_) | TypeKind::Enum(_) => 8,
        TypeKind::Unit | TypeKind::Never | TypeKind::CVoid => 0,
        // Widths the checker never constructs; one word is the harmless answer.
        TypeKind::CInt(_) | TypeKind::CUInt(_) => 8,
    }
}

/// Whether `Option[T]` uses the null niche: `None` is a null pointer and
/// `Some(p)` is `p` itself, with no tag word. Only pointer payloads
/// qualify, and those already cross `extern "C"` as bare pointers
/// (`ffi::c_type`), so the internal and C spellings agree by construction —
/// the encoding is ABI-safe because the boundary already speaks it.
pub fn option_is_niche(ty: &TypeKind) -> bool {
    matches!(ty, TypeKind::Option(inner) if matches!(inner.kind, TypeKind::Ptr(_) | TypeKind::CPtr(_)))
}

/// The payload variant index of a declared enum that uses the null niche,
/// if it qualifies: exactly two variants, one unit and one carrying a
/// single pointer payload. The unit variant is the null pointer and the
/// payload variant is the pointer itself, so no tag word is stored — the
/// declared-enum twin of [`option_is_niche`].
///
/// The shape alone decides it here: a `repr(C)` enum is fieldless (the
/// checker refuses payloads), so it can never match, and a non-`repr(C)`
/// enum crosses the C boundary only by pointer, where the layout is
/// internal. The layout walk's twin is
/// `yashy_hir::layout::enum_niche_payload`, which also refuses an
/// integer-tagged repr.
pub fn enum_niche_variant(variants: &[VariantRepr]) -> Option<usize> {
    let payloads: Vec<Vec<TypeKind>> = variants
        .iter()
        .map(|variant| variant.fields.iter().map(|(_, ty)| ty.clone()).collect())
        .collect();
    yashy_hir::layout::enum_niche_payload(&payloads, false, None)
}

/// The tag constant for a variant pattern of a scrutinee type.
///
/// `Option`: `None` = 0, `Some` = 1. `Result`: `Ok` = 0, `Err` = 1. A user
/// enum's tag is the variant's index in declaration order, which is why the
/// caller passes the enum's variant table: a pattern carries only the name.
pub fn variant_tag(
    scrutinee: &TypeKind,
    variant: &str,
    user: Option<&[VariantRepr]>,
) -> Option<u8> {
    match scrutinee {
        TypeKind::Option(_) if option_is_niche(scrutinee) => None,
        TypeKind::Option(_) => match variant {
            "None" => Some(0),
            "Some" => Some(1),
            _ => None,
        },
        TypeKind::Result(_, _) => match variant {
            "Ok" => Some(0),
            "Err" => Some(1),
            _ => None,
        },
        TypeKind::Enum(_) => {
            // A niche enum has no tag to compare; the pattern lowering
            // tests the pointer for null instead (see `patterns.rs`).
            if enum_niche_variant(user?).is_some() {
                return None;
            }
            user?
                .iter()
                .position(|v| v.name == variant)
                .and_then(|index| u8::try_from(index).ok())
        }
        _ => None,
    }
}

/// The first payload field index for a variant of a scrutinee type.
///
/// `Option` stores its single payload at field 1; `Result` stores `Ok`'s at
/// field 1 and `Err`'s at field 2 (see [`repr_type`]). A user enum flattens
/// every variant's fields after the tag, so the index is one plus the fields
/// of the variants declared before it. A unit variant has no payload.
pub fn variant_payload_index(
    scrutinee: &TypeKind,
    variant: &str,
    user: Option<&[VariantRepr]>,
) -> Option<u32> {
    match scrutinee {
        TypeKind::Option(_) if variant == "Some" => {
            Some(if option_is_niche(scrutinee) { 0 } else { 1 })
        }
        TypeKind::Result(_, _) if variant == "Ok" => Some(1),
        TypeKind::Result(_, _) if variant == "Err" => Some(2),
        TypeKind::Enum(_) => {
            let declared = user?;
            // A niche enum's payload variant is the pointer itself, at
            // field 0; its unit variant has no payload.
            if let Some(payload_index) = enum_niche_variant(declared) {
                return if declared[payload_index].name == variant {
                    Some(0)
                } else {
                    None
                };
            }
            let mut index = 1u32;
            for variant_decl in declared {
                if variant_decl.name == variant {
                    return if variant_decl.fields.is_empty() {
                        None
                    } else {
                        Some(index)
                    };
                }
                index += variant_decl.fields.len() as u32;
            }
            None
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yashy_sema::Type;

    /// A unit variant first, then one positional field, then two named ones.
    /// This is the case where a variant's tag and its payload's first field
    /// index differ, which is the whole reason the two lookups are separate.
    fn table() -> Vec<VariantRepr> {
        vec![
            VariantRepr {
                name: "Empty".to_string(),
                fields: Vec::new(),
            },
            VariantRepr {
                name: "One".to_string(),
                fields: vec![(None, TypeKind::I64)],
            },
            VariantRepr {
                name: "Pair".to_string(),
                fields: vec![
                    (Some("left".to_string()), TypeKind::I64),
                    (Some("right".to_string()), TypeKind::I64),
                ],
            },
        ]
    }

    #[test]
    fn an_enums_tag_is_its_declaration_index_and_its_payload_starts_after_the_gaps() {
        let ty = TypeKind::Enum("E".to_string());
        let declared = table();
        assert_eq!(repr_type(&ty), "%enum.E");
        assert_eq!(variant_tag(&ty, "Empty", Some(&declared)), Some(0));
        assert_eq!(variant_tag(&ty, "One", Some(&declared)), Some(1));
        assert_eq!(variant_tag(&ty, "Pair", Some(&declared)), Some(2));
        assert_eq!(variant_payload_index(&ty, "Empty", Some(&declared)), None);
        assert_eq!(variant_payload_index(&ty, "One", Some(&declared)), Some(1));
        // `Pair` is tag 2 and its first field is field 2 as well because the
        // variants before it contribute one field each. The distinguishing case
        // is a *later* variant: `Last` is tag 3, after four payload fields.
        let mut four = declared;
        four.push(VariantRepr {
            name: "Last".to_string(),
            fields: vec![(None, TypeKind::CUInt(8))],
        });
        assert_eq!(variant_tag(&ty, "Last", Some(&four)), Some(3));
        assert_eq!(variant_payload_index(&ty, "Last", Some(&four)), Some(4));
    }

    #[test]
    fn a_two_variant_pointer_enum_uses_the_null_niche() {
        // `enum Holder { Empty, Ptr(*mut int) }`: no tag exists to compare,
        // and the payload variant's field is the value itself at index 0.
        let holder = TypeKind::Enum("Holder".to_string());
        let declared = vec![
            VariantRepr {
                name: "Empty".to_string(),
                fields: Vec::new(),
            },
            VariantRepr {
                name: "Ptr".to_string(),
                fields: vec![(None, TypeKind::Ptr(Box::new(ty(TypeKind::I64))))],
            },
        ];
        assert_eq!(enum_niche_variant(&declared), Some(1));
        assert_eq!(variant_tag(&holder, "Empty", Some(&declared)), None);
        assert_eq!(variant_tag(&holder, "Ptr", Some(&declared)), None);
        assert_eq!(variant_payload_index(&holder, "Empty", Some(&declared)), None);
        assert_eq!(variant_payload_index(&holder, "Ptr", Some(&declared)), Some(0));
        // A third variant breaks the niche: two unit variants cannot both
        // be the null pointer.
        let mut three = declared.clone();
        three.push(VariantRepr {
            name: "Other".to_string(),
            fields: Vec::new(),
        });
        assert_eq!(enum_niche_variant(&three), None);
        assert_eq!(variant_tag(&holder, "Ptr", Some(&three)), Some(1));
    }

    fn ty(kind: TypeKind) -> Type {
        Type {
            kind,
            span: yashy_common::Span::new(0, 0),
        }
    }

    #[test]
    fn a_tuple_is_sized_like_the_llvm_struct_it_is() {
        // `{ i64, i1 }` is 16 bytes: the bool pads to the i64's alignment. Its
        // own alignment is still 8, so an outer tuple must not align it to its
        // size -- that is the case a size-derived alignment gets wrong.
        let inner = TypeKind::Tuple(vec![ty(TypeKind::I64), ty(TypeKind::Bool)]);
        assert_eq!(size_of(&inner), 16);
        assert_eq!(alignment_of(&inner), 8);

        // LLVM: the i64 at 0, the 16-byte nested tuple at 8, the last i64 at
        // 24, and the whole struct rounded to 32.
        let outer = TypeKind::Tuple(vec![ty(TypeKind::I64), ty(inner), ty(TypeKind::I64)]);
        assert_eq!(size_of(&outer), 32);
        assert_eq!(alignment_of(&outer), 8);

        // Two eight-byte scalars and a lone bool are the simple ends of the
        // rule: size 16, and size 1 with alignment 1.
        assert_eq!(
            size_of(&TypeKind::Tuple(vec![ty(TypeKind::I64), ty(TypeKind::F64)])),
            16
        );
        assert_eq!(size_of(&TypeKind::Tuple(vec![ty(TypeKind::Bool)])), 1);
    }
}
