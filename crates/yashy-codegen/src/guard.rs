//! `guard`: running a call at a fault boundary.
//!
//! A Yashy fault (`panic`, a checked overflow, a division by zero, a shift
//! count out of range, a bad character value, a grapheme index past the end)
//! prints its position and ends the process. `guard(f, args...)` runs the same
//! call at a boundary instead: the runtime keeps a per-thread `setjmp` frame,
//! a fault `longjmp`s to it, and the expression answers `None` where an
//! uncaught fault would have ended the program. A call that returns answers
//! `Some(result)`.
//!
//! # The thunk
//!
//! The boundary lives in C, and `setjmp`'s frame has to be the frame the jump
//! returns to, so the guarded call cannot be emitted inline in the caller: a
//! runtime function owns the frame and calls a thunk. One thunk is synthesized
//! per `guard` site, with its own argument record:
//!
//! ```text
//! { i8* code, i8* env, <argument>, ..., i8* out }
//! ```
//!
//! The record holds the function value's two words (every call through a
//! function value passes the environment first), the argument, and the address
//! of the result slot. The thunk unpacks it, calls the code pointer, and stores
//! the result; `@yashy_fault_run` answers 0 when that happened and 1 when a
//! fault resumed at the frame, in which case the slot is untouched and stays
//! zeroed.
//!
//! The argument is stored in the record rather than passed to the runtime
//! because the runtime knows nothing about Yashy types: it only needs the
//! thunk and the record's address. A `string` argument is handed to the callee
//! as the usual `ptr byval(%yashy_str)` copy, which is why the probe is the
//! field's address rather than a loaded value.
//!
//! # What a caught fault does not do
//!
//! Running the abandoned frame's `defer` blocks needs unwinding tables, and
//! the language has nothing to unwind (no destructors, no exceptions). A
//! caught fault therefore skips them, which the runtime's fault-boundary
//! section documents; a guard belongs at a boundary that ends a unit of work.

use yashy_sema::{expr_ty, HirExpr, TypeKind};

use crate::expr_gen::{gen_expr, FnCtx, GenValue};
use crate::fn_gen::fn_return_repr;
use crate::ir::repr_type;
use crate::slices::option_from_flag;

/// The IR spelling of a function value.
const FUNC_REPR: &str = "{ i8*, i8* }";

fn unit() -> GenValue {
    GenValue {
        value: String::new(),
        ty: TypeKind::Unit,
    }
}

/// Lower `guard(f, args...) -> Option[R]`.
pub fn gen_guard(
    ctx: &mut FnCtx<'_>,
    callee: &HirExpr,
    args: &[HirExpr],
    ty: &TypeKind,
) -> GenValue {
    let function_ty = expr_ty(callee);
    let TypeKind::Func(params, _) = &function_ty.kind else {
        return unit();
    };
    let TypeKind::Option(element) = ty else {
        return unit();
    };
    let element_kind = element.kind.clone();
    let element_repr = repr_type(&element_kind);
    // The checker rejected a `void` body: `Some` needs a value to hand back.
    let result_repr = fn_return_repr(&element_kind);

    // The record the runtime carries across the boundary. Indices 0 and 1 are
    // the function value's code and environment; the argument follows; the
    // result-slot address is last.
    let mut fields = vec!["i8*".to_string(), "i8*".to_string()];
    fields.extend(params.iter().map(|parameter| repr_type(&parameter.kind)));
    fields.push("i8*".to_string());
    let record_ty = format!("{{ {} }}", fields.join(", "));
    let out_index = 2 + params.len();

    let callable = gen_expr(ctx, callee);
    let code = ctx.tmp();
    ctx.push(format!(
        "{code} = extractvalue {FUNC_REPR} {}, 0",
        callable.value
    ));
    let environment = ctx.tmp();
    ctx.push(format!(
        "{environment} = extractvalue {FUNC_REPR} {}, 1",
        callable.value
    ));

    let record = ctx.alloc_slot();
    ctx.push_alloca(format!("{record} = alloca {record_ty}"));
    let code_field = ctx.tmp();
    ctx.push(format!(
        "{code_field} = getelementptr inbounds {record_ty}, ptr {record}, i32 0, i32 0"
    ));
    ctx.push(format!("store i8* {code}, ptr {code_field}"));
    let environment_field = ctx.tmp();
    ctx.push(format!(
        "{environment_field} = getelementptr inbounds {record_ty}, ptr {record}, i32 0, i32 1"
    ));
    ctx.push(format!("store i8* {environment}, ptr {environment_field}"));

    for (index, (argument, parameter)) in args.iter().zip(params.iter()).enumerate() {
        let lowered = gen_expr(ctx, argument);
        let repr = repr_type(&parameter.kind);
        let field = ctx.tmp();
        ctx.push(format!(
            "{field} = getelementptr inbounds {record_ty}, ptr {record}, i32 0, i32 {}",
            index + 2
        ));
        ctx.push(format!("store {repr} {}, ptr {field}", lowered.value));
    }

    // The result slot starts zeroed: the fault path never writes it, and the
    // `Option` builder loads the payload whatever the tag says.
    let out = ctx.alloc_slot();
    ctx.push_alloca(format!("{out} = alloca {element_repr}"));
    ctx.push(format!("store {element_repr} zeroinitializer, ptr {out}"));
    let out_field = ctx.tmp();
    ctx.push(format!(
        "{out_field} = getelementptr inbounds {record_ty}, ptr {record}, i32 0, i32 {out_index}"
    ));
    ctx.push(format!("store i8* {out}, ptr {out_field}"));

    // One thunk per site: its parameter list is this record's shape, so the
    // same function guarded with different argument types gets a thunk that
    // matches its own bytes.
    let index = ctx.module.next_guard_entry();
    let entry = ctx.module.tagged(&format!("yashy_guard_entry_{index}"));
    let mut lines = Vec::new();
    lines.push(format!("define void @{entry}(i8* %raw) {{"));
    lines.push("entry:".to_string());
    lines.push(format!(
        "  %code_field = getelementptr inbounds {record_ty}, ptr %raw, i32 0, i32 0"
    ));
    lines.push("  %code = load i8*, ptr %code_field".to_string());
    lines.push(format!(
        "  %environment_field = getelementptr inbounds {record_ty}, ptr %raw, i32 0, i32 1"
    ));
    lines.push("  %environment = load i8*, ptr %environment_field".to_string());
    let mut call_args = vec!["i8* %environment".to_string()];
    for (index, parameter) in params.iter().enumerate() {
        let repr = repr_type(&parameter.kind);
        let field = format!("%arg{index}_p");
        lines.push(format!(
            "  {field} = getelementptr inbounds {record_ty}, ptr %raw, i32 0, i32 {}",
            index + 2
        ));
        if matches!(parameter.kind, TypeKind::Str) {
            call_args.push(format!("ptr byval(%yashy_str) {field}"));
        } else {
            lines.push(format!("  %arg{index}_v = load {repr}, ptr {field}"));
            call_args.push(format!("{repr} %arg{index}_v"));
        }
    }
    lines.push(format!(
        "  %result = call {result_repr} %code({})",
        call_args.join(", ")
    ));
    lines.push(format!(
        "  %out_field = getelementptr inbounds {record_ty}, ptr %raw, i32 0, i32 {out_index}"
    ));
    lines.push("  %out = load i8*, ptr %out_field".to_string());
    lines.push(format!("  store {result_repr} %result, ptr %out"));
    lines.push("  ret void".to_string());
    lines.push("}".to_string());
    ctx.module.add_synthesized_function(lines);

    let status = ctx.tmp();
    ctx.push(format!(
        "{status} = call i32 @yashy_fault_run(i8* @{entry}, i8* {record})"
    ));
    let returned = ctx.tmp();
    ctx.push(format!("{returned} = icmp eq i32 {status}, 0"));
    let flag = ctx.tmp();
    ctx.push(format!("{flag} = zext i1 {returned} to i64"));
    option_from_flag(ctx, &flag, &out, &element_kind, ty)
}
