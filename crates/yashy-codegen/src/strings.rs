//! String operations that are runtime calls rather than instructions.
//!
//! A `string` value is a pointer to a refcounted `%yashy_str` (see
//! `crate::module` and the master plan's ledger L1), so there is no instruction
//! that concatenates or compares one. Each operator here is a call into the
//! runtime half of ledger L1, and each is a place a **temporary is consumed**:
//! the runtime copies the bytes it is given and keeps no pointer, so an operand
//! the expression itself built is released right after the call. A literal
//! (refcount -1) and a local's value are not owned names and are left alone.
//!
//! A generated `string` is now the `%yashy_str` struct itself. The runtime
//! entry points still take a pointer, so `stage_str` and `unpack_str` are the
//! bridge at every call boundary.

use yashy_sema::{BinOp, HirExpr, TypeKind};

use crate::expr_gen::{gen_expr, FnCtx, GenValue, RefKind};

/// Entry-block storage for one string value.
///
/// LLVM keeps one static slot per function; the slot dominates every use,
/// including uses inside a loop. The runtime still takes a pointer to the
/// header, so every generated string value is staged here before a call.
pub fn stage_str(ctx: &mut FnCtx<'_>, value: &str) -> String {
    let slot = ctx.alloc_slot();
    ctx.push_alloca(format!("{slot} = alloca %yashy_str"));
    ctx.push(format!("store %yashy_str {value}, ptr {slot}"));
    slot
}

/// The string value held at `ptr`, as an SSA `%yashy_str`.
pub fn unpack_str(ctx: &mut FnCtx<'_>, ptr: &str) -> String {
    let value = ctx.tmp();
    ctx.push(format!("{value} = load %yashy_str, ptr {ptr}"));
    value
}

/// Move a pointer-API string result into a value slot.
///
/// A constructor without an `_into` counterpart still returns a heap header
/// from C. `yashy_str_take` copies the struct and frees only that header;
/// loading the pointer directly would leak one allocation per result.
pub fn take_str(ctx: &mut FnCtx<'_>, pointer: &str) -> String {
    let slot = ctx.alloc_slot();
    ctx.push_alloca(format!("{slot} = alloca %yashy_str"));
    ctx.push(format!("call void @yashy_str_take(i8* {pointer}, ptr {slot})"));
    unpack_str(ctx, &slot)
}

/// Call a runtime entry point whose arguments are already IR operands.
/// A string result is loaded back into the by-value representation.
pub fn call_raw_str(ctx: &mut FnCtx<'_>, ret_ty: &str, name: &str, args: &[&str]) -> String {
    let result = ctx.tmp();
    ctx.push(format!(
        "{result} = call {ret_ty} @{name}({})",
        args.join(", ")
    ));
    if ret_ty == "i8*" {
        take_str(ctx, &result)
    } else {
        result
    }
}

/// Call a runtime entry point, writing a fresh string into the caller's slot
/// when the entry point has a by-value twin.
///
/// `args` are already-formatted IR operands; the out pointer is prepended.
pub fn call_ctor(ctx: &mut FnCtx<'_>, name: &str, args: &[String]) -> String {
    if into_symbol(name).is_some() {
        let operands: Vec<&str> = args.iter().map(String::as_str).collect();
        return call_str_into(ctx, name, &operands);
    }
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    call_raw_str(ctx, "i8*", name, &refs)
}

/// The pointer constructor whose result has a by-value `_into` counterpart.
/// Only constructors that can build their header in the caller's slot are
/// listed; the rest keep the pointer path and still allocate a header.
pub fn into_symbol(name: &str) -> Option<&'static str> {
    match name {
        "yashy_str_from_i64" => Some("yashy_str_from_i64_into"),
        "yashy_str_from_bool" => Some("yashy_str_from_bool_into"),
        "yashy_str_from_char" => Some("yashy_str_from_char_into"),
        "yashy_str_from_f64" => Some("yashy_str_from_f64_into"),
        "yashy_str_from_f64_prec" => Some("yashy_str_from_f64_prec_into"),
        "yashy_str_concat" => Some("yashy_str_concat_into"),
        "yashy_str_append" => Some("yashy_str_append_into"),
        "yashy_str_slice" => Some("yashy_str_slice_into"),
        "yashy_str_nfc" => Some("yashy_str_nfc_into"),
        "yashy_str_nfd" => Some("yashy_str_nfd_into"),
        "yashy_str_nfkc" => Some("yashy_str_nfkc_into"),
        "yashy_str_nfkd" => Some("yashy_str_nfkd_into"),
        "yashy_str_case_fold" => Some("yashy_str_case_fold_into"),
        "yashy_str_to_upper" => Some("yashy_str_to_upper_into"),
        "yashy_str_to_lower" => Some("yashy_str_to_lower_into"),
        "yashy_str_trim" => Some("yashy_str_trim_into"),
        "yashy_str_trim_start" => Some("yashy_str_trim_start_into"),
        "yashy_str_trim_end" => Some("yashy_str_trim_end_into"),
        "yashy_str_replace" => Some("yashy_str_replace_into"),
        "yashy_str_repeat" => Some("yashy_str_repeat_into"),
        "yashy_str_pad" => Some("yashy_str_pad_into"),
        "yashy_str_grapheme_at" => Some("yashy_str_grapheme_at_into"),
        "yashy_str_grapheme_slice" => Some("yashy_str_grapheme_slice_into"),
        "yashy_str_debug" => Some("yashy_str_debug_into"),
        "yashy_str_debug_char" => Some("yashy_str_debug_char_into"),
        _ => None,
    }
}

/// Build a string value directly in a fresh entry-block slot.
///
/// This is the by-value construction path: the runtime writes a short result
/// into the slot, so no header is allocated. The returned SSA value is the
/// loaded struct; the slot is still the storage later calls stage from.
pub fn call_str_into(ctx: &mut FnCtx<'_>, name: &str, args: &[&str]) -> String {
    let out = ctx.alloc_slot();
    ctx.push_alloca(format!("{out} = alloca %yashy_str"));
    let mut operands = vec![format!("ptr {out}")];
    operands.extend(args.iter().map(|arg| arg.to_string()));
    ctx.push(format!(
        "call void @{name}_into({})",
        operands.join(", ")
    ));
    unpack_str(ctx, &out)
}

/// Build a two-operand result in a fresh slot, staging both operands.
pub fn call_str_into2(ctx: &mut FnCtx<'_>, name: &str, left: &str, right: &str) -> String {
    let a = format!("ptr {}", stage_str(ctx, left));
    let b = format!("ptr {}", stage_str(ctx, right));
    call_str_into(ctx, name, &[&a, &b])
}

/// Call a one-string runtime entry point and unpack a by-value result.
///
/// `ret_ty` is passed rather than inferred from the symbol: the family
/// includes `yashy_str_len` (`i64`), `yashy_str_byte_at` (`i8`), `eq` (`i1`)
/// and the constructors (`i8*`), and a name table would hide that here.
pub fn call_str1(ctx: &mut FnCtx<'_>, ret_ty: &str, name: &str, value: &str) -> String {
    let slot = stage_str(ctx, value);
    if ret_ty == "i8*" && into_symbol(name).is_some() {
        return call_str_into(ctx, name, &[&format!("ptr {slot}")]);
    }
    let result = ctx.tmp();
    ctx.push(format!("{result} = call {ret_ty} @{name}(ptr {slot})"));
    if ret_ty == "i8*" {
        take_str(ctx, &result)
    } else {
        result
    }
}

/// Call a two-string runtime entry point and unpack a by-value result.
pub fn call_str2(
    ctx: &mut FnCtx<'_>,
    ret_ty: &str,
    name: &str,
    left: &str,
    right: &str,
) -> String {
    let left_slot = stage_str(ctx, left);
    let right_slot = stage_str(ctx, right);
    if ret_ty == "i8*" && into_symbol(name).is_some() {
        return call_str_into(
            ctx,
            name,
            &[
                &format!("ptr {left_slot}"),
                &format!("ptr {right_slot}"),
            ],
        );
    }
    let result = ctx.tmp();
    ctx.push(format!(
        "{result} = call {ret_ty} @{name}(ptr {left_slot}, ptr {right_slot})"
    ));
    if ret_ty == "i8*" {
        take_str(ctx, &result)
    } else {
        result
    }
}

/// The IR spelling of a slice header, matching `crate::slices`.
const SLICE_REPR: &str = "{ i8*, i64, i64 }";

/// Lower one binary operator applied to two `string` operands.
///
/// `+` concatenates and `==`/`!=` compare contents. The checker permits no
/// other operator on two strings, so an unexpected one is a compiler bug: it
/// produces a comment and a `false` rather than a call to a symbol that does not
/// exist, which keeps the module loadable and the bug visible.
pub fn gen_string_binary(ctx: &mut FnCtx<'_>, op: BinOp, l: &GenValue, r: &GenValue) -> GenValue {
    match op {
        BinOp::Add => {
            // A left operand this expression built is a temporary with no other
            // reader, so the runtime can extend its buffer instead of copying
            // it into a fresh string. That is the shape of every left-grouped
            // chain -- `"a" + "b" + "c"`, and the tree a debug printer or an
            // interpolation builds -- so the chain stays linear in the bytes it
            // produces rather than copying the whole prefix at each step.
            //
            // `yashy_str_append` takes over the left reference: it returns the
            // same pointer when it can grow in place, and otherwise builds a
            // new string and releases the old one. Either way the temporary is
            // forgotten here and the result is what the caller owns.
            if ctx.is_owned(&l.value) {
                let appended = call_str_into2(ctx, "yashy_str_append", &l.value, &r.value);
                ctx.forget_owned(&l.value);
                ctx.mark_owned(&appended, RefKind::Str);
                ctx.release_owned(&r.value);
                return GenValue {
                    value: appended,
                    ty: TypeKind::Str,
                };
            }
            let joined = call_str_into2(ctx, "yashy_str_concat", &l.value, &r.value);
            // The result is a fresh string the caller owns; the operands have
            // been copied, so an owned one is released here.
            ctx.mark_owned(&joined, RefKind::Str);
            ctx.release_owned(&l.value);
            ctx.release_owned(&r.value);
            GenValue {
                value: joined,
                ty: TypeKind::Str,
            }
        }
        BinOp::Eq | BinOp::Ne => {
            let equal = call_str2(ctx, "i1", "yashy_str_eq", &l.value, &r.value);
            // The comparison reads the bytes and keeps nothing.
            ctx.release_owned(&l.value);
            ctx.release_owned(&r.value);
            if op == BinOp::Eq {
                return GenValue {
                    value: equal,
                    ty: TypeKind::Bool,
                };
            }
            let negated = ctx.tmp();
            ctx.push(format!("{negated} = xor i1 {equal}, true"));
            GenValue {
                value: negated,
                ty: TypeKind::Bool,
            }
        }
        other => {
            ctx.push(format!(
                "; note: `{other:?}` on two strings has no runtime call"
            ));
            GenValue {
                value: "false".to_string(),
                ty: TypeKind::Bool,
            }
        }
    }
}

/// Lower `byte_at(s, i)`: the byte at `i`, or 0 when `i` is out of range.
///
/// A byte string, so the value is a byte and not a character: `byte_at("é", 0)`
/// is `0xC3`. Out of range is an answer rather than a fault, matching the
/// runtime (ledger L1). The string is read and nothing is kept, so a temporary
/// is consumed.
pub fn gen_str_byte_at(ctx: &mut FnCtx<'_>, args: &[yashy_sema::HirExpr]) -> GenValue {
    let value = args
        .first()
        .map(|a| crate::expr_gen::gen_expr(ctx, a))
        .filter(|v| !v.value.is_empty())
        .map(|v| v.value)
        .unwrap_or_else(|| "%yashy_str zeroinitializer".to_string());
    let index = args
        .get(1)
        .map(|a| crate::expr_gen::gen_expr(ctx, a))
        .filter(|v| !v.value.is_empty())
        .map(|v| v.value)
        .unwrap_or_else(|| "0".to_string());
    let slot = stage_str(ctx, &value);
    let byte = ctx.tmp();
    ctx.push(format!(
        "{byte} = call i8 @yashy_str_byte_at(ptr {slot}, i64 {index})"
    ));
    ctx.release_owned(&value);
    GenValue {
        value: byte,
        ty: TypeKind::Char,
    }
}

/// Lower `len(s)`: the byte length of a string.
///
/// Bytes, not characters: a Yashy string is a byte string, so `len("é")` is 2.
/// The length is stored, so this reads a field rather than scanning -- which is
/// also why measuring a string does not keep it alive.
pub fn gen_str_len(ctx: &mut FnCtx<'_>, args: &[yashy_sema::HirExpr]) -> GenValue {
    let value = args
        .first()
        .map(|a| crate::expr_gen::gen_expr(ctx, a))
        .filter(|v| !v.value.is_empty())
        .map(|v| v.value)
        .unwrap_or_else(|| "%yashy_str zeroinitializer".to_string());
    let length = call_str1(ctx, "i64", "yashy_str_len", &value);
    // The length is read out and nothing is kept, so a temporary is consumed.
    ctx.release_owned(&value);
    GenValue {
        value: length,
        ty: TypeKind::I64,
    }
}

fn unit() -> GenValue {
    GenValue {
        value: String::new(),
        ty: TypeKind::Unit,
    }
}

/// Lower `graphemes(s)`: the grapheme cluster count of a string.
///
/// Unlike `len` (bytes), this scans the string with UAX #29 segmentation, so
/// `"é"` (one code point, two bytes) counts 1 and a flag emoji counts 1.
/// The string is read and nothing is kept, so a temporary is consumed.
pub fn gen_str_graphemes(ctx: &mut FnCtx<'_>, args: &[yashy_sema::HirExpr]) -> GenValue {
    let value = args
        .first()
        .map(|a| crate::expr_gen::gen_expr(ctx, a))
        .filter(|v| !v.value.is_empty())
        .map(|v| v.value)
        .unwrap_or_else(|| "%yashy_str zeroinitializer".to_string());
    let count = call_str1(ctx, "i64", "yashy_str_grapheme_count", &value);
    ctx.release_owned(&value);
    GenValue {
        value: count,
        ty: TypeKind::I64,
    }
}

/// Lower `char_at(s, i)`: the whole grapheme cluster at `i`.
///
/// An index out of range is a fault (the verifier proves it where it can;
/// otherwise the program panics with a position), never a silent truncation.
/// The result is a fresh owned string.
pub fn gen_str_grapheme_at(ctx: &mut FnCtx<'_>, args: &[yashy_sema::HirExpr]) -> GenValue {
    let value = args
        .first()
        .map(|a| crate::expr_gen::gen_expr(ctx, a))
        .filter(|v| !v.value.is_empty())
        .map(|v| v.value)
        .unwrap_or_else(|| "%yashy_str zeroinitializer".to_string());
    let index = args
        .get(1)
        .map(|a| crate::expr_gen::gen_expr(ctx, a))
        .filter(|v| !v.value.is_empty())
        .map(|v| v.value)
        .unwrap_or_else(|| "0".to_string());
    let slot = stage_str(ctx, &value);
    let cluster = call_ctor(
        ctx,
        "yashy_str_grapheme_at",
        &[format!("ptr {slot}"), format!("i64 {index}")],
    );
    ctx.release_owned(&value);
    ctx.mark_owned(&cluster, RefKind::Str);
    GenValue {
        value: cluster,
        ty: TypeKind::Str,
    }
}

/// Lower `substring(s, start, end)`: the clusters in `[start, end)`.
///
/// Ranges are grapheme indices and clamp to the string; a cluster is never
/// split. The result is a fresh owned string.
pub fn gen_str_grapheme_slice(ctx: &mut FnCtx<'_>, args: &[yashy_sema::HirExpr]) -> GenValue {
    let value = args
        .first()
        .map(|a| crate::expr_gen::gen_expr(ctx, a))
        .filter(|v| !v.value.is_empty())
        .map(|v| v.value)
        .unwrap_or_else(|| "%yashy_str zeroinitializer".to_string());
    let start = args
        .get(1)
        .map(|a| crate::expr_gen::gen_expr(ctx, a))
        .filter(|v| !v.value.is_empty())
        .map(|v| v.value)
        .unwrap_or_else(|| "0".to_string());
    let end = args
        .get(2)
        .map(|a| crate::expr_gen::gen_expr(ctx, a))
        .filter(|v| !v.value.is_empty())
        .map(|v| v.value)
        .unwrap_or_else(|| "0".to_string());
    let slot = stage_str(ctx, &value);
    let sliced = call_ctor(
        ctx,
        "yashy_str_grapheme_slice",
        &[
            format!("ptr {slot}"),
            format!("i64 {start}"),
            format!("i64 {end}"),
        ],
    );
    ctx.release_owned(&value);
    ctx.mark_owned(&sliced, RefKind::Str);
    GenValue {
        value: sliced,
        ty: TypeKind::Str,
    }
}

/// Lower a normalization or case-folding builtin. `symbol` is the runtime
/// entry point (`yashy_str_nfc`, `yashy_str_case_fold`, ...). Each returns a
/// fresh owned string, so the input temporary is released after the call.
pub fn gen_str_transform(ctx: &mut FnCtx<'_>, args: &[HirExpr], symbol: &str) -> GenValue {
    let value = args
        .first()
        .map(|a| crate::expr_gen::gen_expr(ctx, a))
        .filter(|v| !v.value.is_empty())
        .map(|v| v.value)
        .unwrap_or_else(|| "%yashy_str zeroinitializer".to_string());
    let out = call_str1(ctx, "i8*", symbol, &value);
    ctx.release_owned(&value);
    ctx.mark_owned(&out, RefKind::Str);
    GenValue {
        value: out,
        ty: TypeKind::Str,
    }
}

/// Lower `display_width(s)`: the string's width in terminal cells.
pub fn gen_str_display_width(ctx: &mut FnCtx<'_>, args: &[HirExpr]) -> GenValue {
    let value = args
        .first()
        .map(|a| crate::expr_gen::gen_expr(ctx, a))
        .filter(|v| !v.value.is_empty())
        .map(|v| v.value)
        .unwrap_or_else(|| "%yashy_str zeroinitializer".to_string());
    let width = call_str1(ctx, "i64", "yashy_str_display_width", &value);
    ctx.release_owned(&value);
    GenValue {
        value: width,
        ty: TypeKind::I64,
    }
}

/// Lower `str_get(s, i) -> Option[i64]`: the byte at `i`, or `None` out of
/// range. The runtime writes the byte through an out slot because `Option`
/// needs a payload even on the `None` path.
pub fn gen_str_get(ctx: &mut FnCtx<'_>, args: &[HirExpr], option_ty: &TypeKind) -> GenValue {
    let TypeKind::Option(element) = option_ty else {
        return unit();
    };
    let (Some(value_expr), Some(index_expr)) = (args.first(), args.get(1)) else {
        return unit();
    };
    let value = gen_expr(ctx, value_expr);
    let index = gen_expr(ctx, index_expr);
    let out_slot = ctx.alloc_slot();
    ctx.push_alloca(format!("{out_slot} = alloca i64"));
    ctx.push(format!("store i64 0, ptr {out_slot}"));
    let slot = stage_str(ctx, &value.value);
    let flag = ctx.tmp();
    ctx.push(format!(
        "{flag} = call i64 @yashy_str_get(ptr {slot}, i64 {}, ptr {out_slot})",
        index.value
    ));
    ctx.release_owned(&value.value);
    crate::slices::option_from_flag(ctx, &flag, &out_slot, &element.kind, option_ty)
}

/// Lower `str_index_of(s, needle) -> Option[i64]`.
///
/// The runtime returns -1 for a miss, so the flag is the comparison against
/// zero and the same value is the payload for a hit.
pub fn gen_str_index_of(ctx: &mut FnCtx<'_>, args: &[HirExpr], option_ty: &TypeKind) -> GenValue {
    let TypeKind::Option(element) = option_ty else {
        return unit();
    };
    let (Some(value_expr), Some(needle_expr)) = (args.first(), args.get(1)) else {
        return unit();
    };
    let value = gen_expr(ctx, value_expr);
    let needle = gen_expr(ctx, needle_expr);
    let value_slot = stage_str(ctx, &value.value);
    let needle_slot = stage_str(ctx, &needle.value);
    let found_at = ctx.tmp();
    ctx.push(format!(
        "{found_at} = call i64 @yashy_str_index_of(ptr {value_slot}, ptr {needle_slot})"
    ));
    ctx.release_owned(&value.value);
    ctx.release_owned(&needle.value);
    let found = ctx.tmp();
    ctx.push(format!("{found} = icmp sge i64 {found_at}, 0"));
    let flag = ctx.tmp();
    ctx.push(format!("{flag} = zext i1 {found} to i64"));
    let out_slot = ctx.alloc_slot();
    ctx.push_alloca(format!("{out_slot} = alloca i64"));
    ctx.push(format!("store i64 {found_at}, ptr {out_slot}"));
    crate::slices::option_from_flag(ctx, &flag, &out_slot, &element.kind, option_ty)
}

/// Lower `str_split(s, separator) -> []string`.
///
/// The runtime fills an out header; every element it puts in the result is a
/// fresh owned string, so freeing the slice releases the pieces.
pub fn gen_str_split(ctx: &mut FnCtx<'_>, args: &[HirExpr], slice_ty: &TypeKind) -> GenValue {
    if !matches!(slice_ty, TypeKind::Slice(_)) {
        return unit();
    }
    let (Some(value_expr), Some(separator_expr)) = (args.first(), args.get(1)) else {
        return unit();
    };
    let value = gen_expr(ctx, value_expr);
    let separator = gen_expr(ctx, separator_expr);
    let out_slot = ctx.alloc_slot();
    ctx.push_alloca(format!("{out_slot} = alloca {SLICE_REPR}"));
    ctx.push(format!("store {SLICE_REPR} zeroinitializer, ptr {out_slot}"));
    let value_slot = stage_str(ctx, &value.value);
    let separator_slot = stage_str(ctx, &separator.value);
    ctx.push(format!(
        "call void @yashy_str_split(ptr {out_slot}, ptr {value_slot}, ptr {separator_slot})"
    ));
    ctx.release_owned(&value.value);
    ctx.release_owned(&separator.value);
    let result = ctx.tmp();
    ctx.push(format!("{result} = load {SLICE_REPR}, ptr {out_slot}"));
    GenValue {
        value: result,
        ty: slice_ty.clone(),
    }
}

/// Lower `str_lines(s) -> []string`: split on `\n`, strip a trailing `\r`,
/// and omit the final empty element after a trailing newline.
pub fn gen_str_lines(ctx: &mut FnCtx<'_>, args: &[HirExpr], slice_ty: &TypeKind) -> GenValue {
    if !matches!(slice_ty, TypeKind::Slice(_)) {
        return unit();
    }
    let Some(value_expr) = args.first() else {
        return unit();
    };
    let value = gen_expr(ctx, value_expr);
    let out_slot = ctx.alloc_slot();
    ctx.push_alloca(format!("{out_slot} = alloca {SLICE_REPR}"));
    ctx.push(format!("store {SLICE_REPR} zeroinitializer, ptr {out_slot}"));
    let slot = stage_str(ctx, &value.value);
    ctx.push(format!("call void @yashy_str_lines(ptr {out_slot}, ptr {slot})"));
    ctx.release_owned(&value.value);
    let result = ctx.tmp();
    ctx.push(format!("{result} = load {SLICE_REPR}, ptr {out_slot}"));
    GenValue {
        value: result,
        ty: slice_ty.clone(),
    }
}
