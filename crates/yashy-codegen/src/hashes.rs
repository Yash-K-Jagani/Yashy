//! `hash_value(value) -> int`, the hash a hashed container needs.
//!
//! The checker hands this the concrete type at each monomorph, so the backend
//! sees the element type it is actually hashing. The rules:
//!
//! - An `int` (and every C integer) is splitmix64-finalised, so adjacent keys
//!   land in different buckets.
//! - `bool` and `char` widen to their byte value first.
//! - A `float` is hashed by its bits, with `-0.0` normalised to `0.0` because
//!   `-0.0 == 0.0` and equal values must hash equal. NaNs are never equal, so
//!   their payload does not matter.
//! - A `string` goes through `yashy_str_hash`, which is the same content hash
//!   the runtime map uses for string keys.
//! - A struct combines its fields' hashes; the checker only lets a struct with
//!   an equality reach here, so every field has a hash too.
//!
//! Anything else hashes to a constant. That keeps the contract (equal values
//! hash equal) rather than breaking it, and the checker only admits types with
//! an equality, so the constant case is unreachable through the source surface.

use yashy_sema::{HirExpr, TypeKind};

use crate::expr_gen::{gen_expr, FnCtx, GenValue};
use crate::ir::repr_type;

/// splitmix64's multiplier, as a signed i64 literal for the IR.
const MIX_MUL: i64 = -4658895280553007687;
/// The second splitmix64 multiplier.
const MIX_MUL2: i64 = -7723592293110705685;

/// Lower `hash_value(value) -> int`.
pub fn gen_hash_value(ctx: &mut FnCtx<'_>, args: &[HirExpr]) -> GenValue {
    let Some(arg) = args.first() else {
        return GenValue {
            value: "0".to_string(),
            ty: TypeKind::I64,
        };
    };
    let value = gen_expr(ctx, arg);
    let hash = hash_of(ctx, &value.value, &value.ty);
    // Hashing reads the value; a temporary that owned a string is released
    // afterwards, the same way a comparison releases its operands.
    ctx.release_owned(&value.value);
    GenValue {
        value: hash,
        ty: TypeKind::I64,
    }
}

/// The hash of one SSA value of a known concrete type.
fn hash_of(ctx: &mut FnCtx<'_>, value: &str, ty: &TypeKind) -> String {
    match ty {
        TypeKind::I64 | TypeKind::CSize => finalize(ctx, value),
        TypeKind::Bool => {
            let wide = ctx.tmp();
            ctx.push(format!("{wide} = zext i1 {value} to i64"));
            finalize(ctx, &wide)
        }
        TypeKind::Char => {
            let wide = ctx.tmp();
            ctx.push(format!("{wide} = zext i8 {value} to i64"));
            finalize(ctx, &wide)
        }
        TypeKind::F64 => hash_float(ctx, value, "double"),
        TypeKind::CFloat(32) => hash_float(ctx, value, "float"),
        TypeKind::CFloat(_) => hash_float(ctx, value, "double"),
        TypeKind::Str => {
            let slot = crate::strings::stage_str(ctx, value);
            let hash = ctx.tmp();
            ctx.push(format!("{hash} = call i64 @yashy_str_hash(ptr {slot})"));
            hash
        }
        TypeKind::CInt(bits) => {
            let wide = ctx.tmp();
            ctx.push(format!("{wide} = sext i{bits} {value} to i64"));
            finalize(ctx, &wide)
        }
        TypeKind::CUInt(bits) => {
            let wide = ctx.tmp();
            ctx.push(format!("{wide} = zext i{bits} {value} to i64"));
            finalize(ctx, &wide)
        }
        TypeKind::Struct(name) => hash_struct(ctx, value, name),
        _ => "0".to_string(),
    }
}

/// A float hash: normalise negative zero, then hash the bits.
fn hash_float(ctx: &mut FnCtx<'_>, value: &str, ir_ty: &str) -> String {
    let zero = ctx.tmp();
    ctx.push(format!("{zero} = fcmp oeq {ir_ty} {value}, 0.0"));
    let normal = ctx.tmp();
    ctx.push(format!(
        "{normal} = select i1 {zero}, {ir_ty} 0.0, {ir_ty} {value}"
    ));
    let bits_ty = if ir_ty == "float" { "i32" } else { "i64" };
    let bits = ctx.tmp();
    ctx.push(format!("{bits} = bitcast {ir_ty} {normal} to {bits_ty}"));
    let wide = if bits_ty == "i32" {
        let wide = ctx.tmp();
        ctx.push(format!("{wide} = zext i32 {bits} to i64"));
        wide
    } else {
        bits
    };
    finalize(ctx, &wide)
}

/// A struct's hash: `acc = acc * 31 + hash(field)` over the emitted layout.
///
/// The emitted order is the struct's own canonical order, not declaration
/// order, which is why each field is looked up through `field_index`.
fn hash_struct(ctx: &mut FnCtx<'_>, value: &str, name: &str) -> String {
    let fields: Vec<TypeKind> = ctx.module.struct_fields(name).to_vec();
    if fields.is_empty() {
        return "0".to_string();
    }
    let repr = repr_type(&TypeKind::Struct(name.to_string()));
    let mut acc = "0".to_string();
    for (index, field_ty) in fields.iter().enumerate() {
        let emitted = ctx.module.field_index(name, index);
        let field = ctx.tmp();
        ctx.push(format!("{field} = extractvalue {repr} {value}, {emitted}"));
        let field_hash = hash_of(ctx, &field, field_ty);
        let scaled = ctx.tmp();
        ctx.push(format!("{scaled} = mul i64 {acc}, 31"));
        let summed = ctx.tmp();
        ctx.push(format!("{summed} = add i64 {scaled}, {field_hash}"));
        acc = summed;
    }
    acc
}

/// splitmix64's finaliser: spread adjacent integer keys across the word.
fn finalize(ctx: &mut FnCtx<'_>, value: &str) -> String {
    let mut current = value.to_string();
    for shift in [30_i64, 27_i64, 31_i64] {
        let shifted = ctx.tmp();
        ctx.push(format!("{shifted} = lshr i64 {current}, {shift}"));
        let mixed = ctx.tmp();
        ctx.push(format!("{mixed} = xor i64 {current}, {shifted}"));
        current = mixed;
        if shift != 31 {
            let multiplier = if shift == 30 { MIX_MUL } else { MIX_MUL2 };
            let scaled = ctx.tmp();
            ctx.push(format!("{scaled} = mul i64 {current}, {multiplier}"));
            current = scaled;
        }
    }
    current
}
