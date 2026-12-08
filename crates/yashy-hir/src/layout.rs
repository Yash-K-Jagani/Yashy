//! A type's size, alignment and field offsets.
//!
//! One walk, three callers: `sizeof`, `alignof` and `offsetof` in the checker,
//! and the backend's own size table. The checker may not depend on the backend
//! (the backend depends on it), so the walk lives here, in the crate both of
//! them already share.
//!
//! # What the walk knows
//!
//! A scalar is a table entry. A struct is its fields in declaration order,
//! each aligned to its own alignment, and the whole rounded up to the largest
//! one. An enum is its tag followed by every variant's payload, flattened in
//! declaration order -- the shape the backend emits as one literal struct. A
//! `repr(C)` enum's tag is a C `int`; every other enum's tag is one byte. The
//! exception is the null niche ([`enum_niche_payload`]): a two-variant enum
//! with one unit variant and one single-pointer payload stores no tag.
//!
//! A declared type is looked up through [`Decls`] because the walk cannot see
//! the program. [`NoDecls`] is the answer for a caller with no declaration
//! table: a struct then has no layout this module can report, and [`layout`]
//! returns `None` rather than inventing one.

use yashy_parser::ast::ReprKind;

use crate::ty::TypeKind;

/// A type's layout: how many bytes it occupies, what it aligns to, and where
/// its fields start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    /// The number of bytes one value occupies, padding included.
    pub size: usize,
    /// The alignment the type's address must have.
    pub align: usize,
    /// The byte offset of each field, in declaration order. Empty for a type
    /// with no fields of its own: a scalar, a tuple, an array or an enum.
    pub offsets: Vec<usize>,
}

/// What the walk needs to know about a program's declared types.
///
/// A struct's layout depends on its fields' types, and a field may name another
/// declared struct, so the lookup has to recurse through the same table the
/// caller holds. Keeping it behind a trait is what lets the checker answer from
/// its own signature table and the backend answer from its module.
pub trait Decls {
    /// The declaration named `name`, reduced to what a layout needs.
    fn named(&self, name: &str) -> Option<NamedType>;
}

/// A declared type, reduced to the fields a layout walk needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NamedType {
    /// A `struct`'s fields, in declaration order.
    ///
    /// The representation is not part of this shape: Yashy has no bit-fields,
    /// unions or packed fields, so C's rules and Yashy's own are the same walk
    /// for every struct the language can declare.
    Struct {
        fields: Vec<TypeKind>,
        repr: Option<yashy_parser::ast::ReprKind>,
    },
    /// An `enum`'s payloads, one list per variant, in declaration order.
    ///
    /// `repr_c` is the one thing about a representation that changes a layout:
    /// a C `enum` is an `int`, so its tag is four bytes rather than one.
    Enum {
        payloads: Vec<Vec<TypeKind>>,
        repr_c: bool,
        tag_bytes: Option<usize>,
    },
}

/// The payload variant index of a declared enum that uses the null niche,
/// if it qualifies.
///
/// The niche shape is the `Option[*mut T]` one: exactly two variants, one
/// unit and one carrying a single pointer payload. The unit variant is
/// the null pointer and the payload variant is the pointer itself, so no
/// tag word is stored. The encoding is ABI-safe only where no C layout
/// was promised: a `repr(C)` enum (whose tag is a C `int`) and an
/// integer-tagged enum (`tag_bytes`) keep their tag, and a non-`repr(C)`
/// enum never crosses the C boundary by value (the checker refuses it),
/// so nothing outside this compiler reads the representation.
pub fn enum_niche_payload(
    payloads: &[Vec<TypeKind>],
    repr_c: bool,
    tag_bytes: Option<usize>,
) -> Option<usize> {
    if repr_c || tag_bytes.is_some() || payloads.len() != 2 {
        return None;
    }
    let mut payload_variant = None;
    for (index, fields) in payloads.iter().enumerate() {
        match fields.as_slice() {
            [] => {}
            [field] if matches!(field, TypeKind::Ptr(_) | TypeKind::CPtr(_)) => {
                if payload_variant.is_some() {
                    return None;
                }
                payload_variant = Some(index);
            }
            _ => return None,
        }
    }
    payload_variant
}

/// A [`Decls`] that knows no declarations.
///
/// A caller that has no declaration table still wants the scalar answers, and
/// gets `None` for a declared type instead of a guess. Guessing here would make
/// `sizeof(Point)` a number that depends on which caller asked.
pub struct NoDecls;

impl Decls for NoDecls {
    fn named(&self, _name: &str) -> Option<NamedType> {
        None
    }
}

/// The layout of `ty`, or `None` when a declared type it mentions is not in
/// `decls`.
pub fn layout(ty: &TypeKind, decls: &dyn Decls) -> Option<Layout> {
    layout_inner(ty, decls, &mut Vec::new())
}

/// The recursive walk, with the named types currently being laid out. A type
/// that names itself by value has no layout; refusing it here keeps a malformed
/// program a diagnostic instead of a stack overflow.
fn layout_inner(ty: &TypeKind, decls: &dyn Decls, seen: &mut Vec<String>) -> Option<Layout> {
    Some(match ty {
        TypeKind::Struct(name) => {
            if seen.contains(name) {
                return None;
            }
            seen.push(name.clone());
            let NamedType::Struct { fields, repr } = decls.named(name)? else {
                return None;
            };
            let order = field_order_inner(&fields, repr, decls, seen);
            let fields_layout_value = layout_fields_inner(&fields, decls, &order, seen)?;
            let result = match repr {
                Some(ReprKind::Packed) => Some(Layout {
                    size: fields
                        .iter()
                        .map(|field| {
                            layout_inner(field, decls, seen)
                                .map(|l| l.size)
                                .unwrap_or(0)
                        })
                        .sum(),
                    align: 1,
                    offsets: fields_layout_value.offsets,
                }),
                Some(ReprKind::Align(align)) => Some(Layout {
                    size: align_up(fields_layout_value.size, align as usize),
                    align: align as usize,
                    offsets: fields_layout_value.offsets,
                }),
                _ => Some(fields_layout_value),
            };
            seen.pop();
            return result;
        }
        TypeKind::Enum(name) => {
            if seen.contains(name) {
                return None;
            }
            seen.push(name.clone());
            let NamedType::Enum {
                payloads,
                repr_c,
                tag_bytes,
            } = decls.named(name)?
            else {
                return None;
            };
            // The null niche (see [`enum_niche_payload`]): the layout is
            // the pointer payload's own, exactly as for `Option[*mut T]`.
            if let Some(payload_index) = enum_niche_payload(&payloads, repr_c, tag_bytes) {
                let pointer = payloads[payload_index][0].clone();
                let result = layout_inner(&pointer, decls, seen);
                seen.pop();
                return result;
            }
            // The tag is a C `int` under `repr(C)` and one byte otherwise, and
            // every payload is appended in declaration order, which is exactly
            // the aggregate the backend defines for the type.
            let mut fields = vec![match tag_bytes {
                Some(bits) => TypeKind::CUInt(bits as u32),
                None if repr_c => TypeKind::CInt(32),
                None => TypeKind::CInt(8),
            }];
            for payload in &payloads {
                fields.extend(payload.iter().cloned());
            }
            let result = fields_layout(&fields, decls, seen)?;
            seen.pop();
            result
        }
        TypeKind::Option(inner) => {
            if matches!(inner.kind, TypeKind::Ptr(_) | TypeKind::CPtr(_)) {
                // The null niche: `None` is a null pointer and `Some(p)` is
                // `p`, so the layout is the payload's own. The codegen
                // (`ir::option_is_niche`) encodes it the same way.
                return layout_inner(&inner.kind, decls, seen);
            }
            let payload = layout_inner(&inner.kind, decls, seen)?;
            let tag = layout_inner(&TypeKind::CInt(8), decls, seen)?;
            fields_layout_from(vec![tag, payload])
        }
        TypeKind::Result(ok, err) => {
            let tag = layout_inner(&TypeKind::CInt(8), decls, seen)?;
            let ok = layout_inner(&ok.kind, decls, seen)?;
            let err = layout_inner(&err.kind, decls, seen)?;
            fields_layout_from(vec![tag, ok, err])
        }
        TypeKind::Tuple(elements) => {
            let fields = elements
                .iter()
                .map(|element| layout_inner(&element.kind, decls, seen))
                .collect::<Option<Vec<_>>>()?;
            fields_layout_from(fields)
        }
        TypeKind::FixedArray(element, length) => {
            let element = layout_inner(&element.kind, decls, seen)?;
            // An array has no padding between elements beyond the element's
            // own stride, and its alignment is the element's.
            let stride = align_up(element.size, element.align);
            Layout {
                size: stride.saturating_mul(*length),
                align: element.align.max(1),
                offsets: Vec::new(),
            }
        }
        TypeKind::Str
        | TypeKind::Ptr(_)
        | TypeKind::CPtr(_)
        | TypeKind::Map(_, _)
        | TypeKind::Mutex
        | TypeKind::Task(_)
        | TypeKind::Channel(_) => Layout {
            size: 8,
            align: 8,
            offsets: Vec::new(),
        },
        TypeKind::Slice(_) => Layout {
            size: 24,
            align: 8,
            offsets: Vec::new(),
        },
        TypeKind::View(_) => Layout {
            size: 16,
            align: 8,
            offsets: Vec::new(),
        },
        // A function value is a code pointer and an environment pointer.
        TypeKind::Func(_, _) => Layout {
            size: 16,
            align: 8,
            offsets: Vec::new(),
        },
        TypeKind::Unit | TypeKind::Never | TypeKind::CVoid => Layout {
            size: 0,
            align: 1,
            offsets: Vec::new(),
        },
        TypeKind::I64 | TypeKind::F64 | TypeKind::CSize => Layout {
            size: 8,
            align: 8,
            offsets: Vec::new(),
        },
        TypeKind::CInt(width) | TypeKind::CUInt(width) => match width {
            8 => Layout {
                size: 1,
                align: 1,
                offsets: Vec::new(),
            },
            16 => Layout {
                size: 2,
                align: 2,
                offsets: Vec::new(),
            },
            64 => Layout {
                size: 8,
                align: 8,
                offsets: Vec::new(),
            },
            _ => Layout {
                size: 4,
                align: 4,
                offsets: Vec::new(),
            },
        },
        TypeKind::CFloat(32) => Layout {
            size: 4,
            align: 4,
            offsets: Vec::new(),
        },
        TypeKind::CFloat(_) => Layout {
            size: 8,
            align: 8,
            offsets: Vec::new(),
        },
        TypeKind::Bool | TypeKind::Char => Layout {
            size: 1,
            align: 1,
            offsets: Vec::new(),
        },
    })
}

/// The order in which a struct's fields are emitted, as declaration indices.
///
/// A representation clause is a promise about bytes, so a declared `repr` fixes
/// the order at declaration order. A plain struct has no such promise: its
/// fields are emitted largest-first (stable on declaration order), which can
/// only remove padding. The result is a permutation of `0..fields.len()`; the
/// d-th entry is the declaration index of the d-th emitted field.
pub fn field_order(fields: &[TypeKind], repr: Option<ReprKind>, decls: &dyn Decls) -> Vec<usize> {
    field_order_inner(fields, repr, decls, &mut Vec::new())
}

fn field_order_inner(
    fields: &[TypeKind],
    repr: Option<ReprKind>,
    decls: &dyn Decls,
    seen: &mut Vec<String>,
) -> Vec<usize> {
    let identity: Vec<usize> = (0..fields.len()).collect();
    if repr.is_some() {
        return identity;
    }
    let sizes: Vec<usize> = fields
        .iter()
        .map(|field| {
            layout_inner(field, decls, seen)
                .map(|found| found.size)
                .unwrap_or(0)
        })
        .collect();
    let mut order = identity;
    order.sort_by(|&a, &b| sizes[b].cmp(&sizes[a]).then_with(|| a.cmp(&b)));
    order
}

/// Lay out `fields` in `order`, reporting offsets in **declaration** order.
///
/// Consumers that name a field keep using its declaration index (offsets,
/// `FieldAccess`, debug info); the backend uses `order` for the emitted
/// aggregate. Both read the same computed placement.
pub fn layout_fields(fields: &[TypeKind], decls: &dyn Decls, order: &[usize]) -> Option<Layout> {
    layout_fields_inner(fields, decls, order, &mut Vec::new())
}

fn layout_fields_inner(
    fields: &[TypeKind],
    decls: &dyn Decls,
    order: &[usize],
    seen: &mut Vec<String>,
) -> Option<Layout> {
    let found = fields
        .iter()
        .map(|field| layout_inner(field, decls, seen))
        .collect::<Option<Vec<_>>>()?;
    let arranged = order
        .iter()
        .map(|&index| found[index].clone())
        .collect::<Vec<_>>();
    let arranged_layout = fields_layout_from(arranged);
    let mut offsets = vec![0usize; fields.len()];
    for (position, &declaration) in order.iter().enumerate() {
        offsets[declaration] = arranged_layout.offsets[position];
    }
    Some(Layout {
        size: arranged_layout.size,
        align: arranged_layout.align,
        offsets,
    })
}

/// Lay out a list of field types by the natural-alignment rule.
fn fields_layout(fields: &[TypeKind], decls: &dyn Decls, seen: &mut Vec<String>) -> Option<Layout> {
    let identity: Vec<usize> = (0..fields.len()).collect();
    layout_fields_inner(fields, decls, &identity, seen)
}

/// The shared walk: each field starts at the next offset that satisfies its
/// alignment, and the total is rounded up to the largest alignment.
fn fields_layout_from(fields: Vec<Layout>) -> Layout {
    let mut size = 0usize;
    let mut align = 1usize;
    let mut offsets = Vec::with_capacity(fields.len());
    for field in fields {
        let field_align = field.align.max(1);
        size = align_up(size, field_align);
        offsets.push(size);
        size = size.saturating_add(field.size);
        align = align.max(field_align);
    }
    Layout {
        size: align_up(size, align),
        align,
        offsets,
    }
}

/// Round `size` up to a multiple of `align`.
fn align_up(size: usize, align: usize) -> usize {
    let align = align.max(1);
    size.div_ceil(align) * align
}
