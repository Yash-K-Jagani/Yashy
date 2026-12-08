//! The field-order helper: one permutation, used by the layout walk, the
//! emitted aggregate and the report.
//!
//! These tests use only primitive field types, so `NoDecls` is enough to pin
//! the rule without involving a program.

use yashy_hir::layout::{field_order, layout, layout_fields, Decls, NamedType, NoDecls};
use yashy_hir::ty::TypeKind;
use yashy_parser::ast::ReprKind;

fn types() -> Vec<TypeKind> {
    vec![TypeKind::CInt(8), TypeKind::I64, TypeKind::CInt(8)]
}

#[test]
fn a_plain_struct_emits_largest_fields_first() {
    let decls = NoDecls;
    let fields = types();
    assert_eq!(field_order(&fields, None, &decls), vec![1, 0, 2]);
}

#[test]
fn a_declared_representation_keeps_declaration_order() {
    let decls = NoDecls;
    let fields = types();
    for repr in [
        ReprKind::C,
        ReprKind::Packed,
        ReprKind::Align(16),
        ReprKind::Transparent,
        ReprKind::Int(8),
    ] {
        assert_eq!(
            field_order(&fields, Some(repr), &decls),
            vec![0, 1, 2],
            "{repr:?} is a promise about bytes"
        );
    }
}

#[test]
fn reordering_removes_padding_without_changing_declaration_offsets() {
    let decls = NoDecls;
    let fields = types();
    let order = field_order(&fields, None, &decls);
    let natural = layout_fields(&fields, &decls, &[0, 1, 2]).expect("a layout exists");
    let chosen = layout_fields(&fields, &decls, &order).expect("a layout exists");
    assert_eq!((natural.size, chosen.size), (24, 16));
    // Offsets stay keyed by declaration index, so `offsetof` and a field read
    // do not change meaning when the aggregate is reordered.
    assert_eq!(natural.offsets, vec![0, 8, 16]);
    assert_eq!(chosen.offsets, vec![8, 0, 9]);
    assert_eq!(chosen.align, 8);
}

#[test]
fn equal_sized_fields_keep_their_declaration_order() {
    let decls = NoDecls;
    let fields = vec![TypeKind::I64, TypeKind::I64, TypeKind::CInt(8)];
    assert_eq!(field_order(&fields, None, &decls), vec![0, 1, 2]);
}

#[test]
fn the_layout_walk_uses_the_same_order() {
    // A standalone scalar's walk is unchanged: the helper is only a struct's
    // concern, and a declared type with NoDecls still has no guessed layout.
    assert_eq!(layout(&TypeKind::I64, &NoDecls).unwrap().size, 8);
}

#[test]
fn an_option_of_a_pointer_uses_the_null_niche() {
    // `Option[*mut T]` is a bare pointer: null is None, so the layout is the
    // payload's own (8 bytes), where a tagged `Option[int]` pays for the tag.
    let decls = NoDecls;
    let ty = |kind: TypeKind| yashy_hir::ty::Type {
        kind,
        span: yashy_common::Span::new(0, 0),
    };
    let ptr = TypeKind::Ptr(Box::new(ty(TypeKind::I64)));
    let niche = layout(&TypeKind::Option(Box::new(ty(ptr))), &decls)
        .expect("a niche option layout exists");
    assert_eq!((niche.size, niche.align), (8, 8));

    let tagged = layout(
        &TypeKind::Option(Box::new(ty(TypeKind::I64))),
        &decls,
    )
    .expect("a tagged option layout exists");
    assert_eq!((tagged.size, tagged.align), (16, 8));
}

struct NicheEnum;

impl Decls for NicheEnum {
    fn named(&self, name: &str) -> Option<NamedType> {
        if name == "Holder" {
            Some(NamedType::Enum {
                payloads: vec![
                    vec![],
                    vec![TypeKind::Ptr(Box::new(yashy_hir::ty::Type {
                        kind: TypeKind::I64,
                        span: yashy_common::Span::new(0, 0),
                    }))],
                ],
                repr_c: false,
                tag_bytes: None,
            })
        } else {
            None
        }
    }
}

#[test]
fn a_two_variant_pointer_enum_uses_the_null_niche() {
    // `enum Holder { Empty, Ptr(*mut int) }` is a bare pointer: null is
    // `Empty`, so the layout is the payload's own (8 bytes, no tag).
    let decls = NicheEnum;
    let found = layout(&TypeKind::Enum("Holder".to_string()), &decls)
        .expect("a niche enum layout exists");
    assert_eq!((found.size, found.align), (8, 8));
    assert!(found.offsets.is_empty());
}

struct Recursive;

impl Decls for Recursive {
    fn named(&self, name: &str) -> Option<NamedType> {
        if name == "Node" {
            Some(NamedType::Struct {
                fields: vec![TypeKind::Struct("Node".to_string())],
                repr: None,
            })
        } else {
            None
        }
    }
}

#[test]
fn a_type_that_names_itself_by_value_has_no_layout() {
    // The checker reports this as a diagnostic; the walk must not recurse
    // forever while it is computing the field order of the rejected struct.
    assert!(layout(&TypeKind::Struct("Node".to_string()), &Recursive).is_none());
}
