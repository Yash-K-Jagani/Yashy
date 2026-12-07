//! Function emission: a checked [`HirFn`] to one `define` block.
//!
//! Every parameter is spilled into an alloca in the entry block, so the body
//! reads and writes it through memory rather than reasoning about SSA phi
//! nodes — the whole M0–M2 backend is deliberately SSA-naive and leans on
//! `mem2reg` in the optimizer instead.
//!
//! Every *other* alloca the body needs lands in the entry block too. They are
//! diverted into `FnCtx::push_alloca` as the body is lowered and spliced in
//! after the `entry:` label here, so no block other than `entry` ever allocates
//! — see that method for why an alloca inside a loop is a real cost and not
//! just a style question.
//!
//! The function always ends with exactly one terminator: a body that returns
//! on every path has already emitted its `ret`, and a body that falls through
//! emits `ret void` or `ret <zero>` for its return type.

use yashy_common::ParamAttrs;
use yashy_sema::{HirExternDecl, HirFn, TypeKind};

use crate::ir::repr_type;
use crate::module::{Module, OptKind};
use crate::stmt_gen::{gen_block, run_defers, Flow};
use crate::FnCtx;

/// The LLVM type a function returns: `void` for the no-value type, else the type's
/// representation.
pub fn fn_return_repr(kind: &TypeKind) -> String {
    match kind {
        TypeKind::Unit | TypeKind::Never => "void".to_string(),
        other => repr_type(other),
    }
}

pub fn gen_fn(module: &mut Module, f: &HirFn) {
    if f.is_async {
        // The frame and poll contract is mandatory lowering: a call must
        // still hand back a task. `--no-opt=async` disables suspension
        // inside the poll (awaits drive inline) rather than the frame.
        //
        // The poll function's frame pointer is named `%task.frame` and the
        // frame's header carries a `name` word with the function's name: a
        // debugger — and the executor's live-task registry, which prints
        // `task.<id>.<fn>` — meets the task by that name rather than by an
        // anonymous pointer. See `crate::async_lower` for the layout.
        crate::async_lower::gen_async_fn(module, f);
        return;
    }
    gen_fn_impl(module, f, false, &crate::ir::fn_symbol(&f.name));
}

/// Emit a lambda as a private function `@<name>(i8* %env, args...)`.
///
/// The environment parameter is the convention every function value carries:
/// a call through a value passes the environment as its first argument, so
/// the function behind the value has to accept one. A lambda that captures
/// nothing ignores it.
///
/// The function is written into a capture buffer rather than into the module
/// body, because a lambda is lowered while the function that contains it is
/// still open, and a `define` block cannot be written inside a function. The
/// caller closes the capture and queues the block.
pub fn gen_lambda(module: &mut Module, f: &HirFn, name: &str) {
    let ret_repr = fn_return_repr(&f.ret.kind);
    let mut params = vec!["i8* %env".to_string()];
    params.extend(parameters(module, f));
    module.push(format!(
        "define {ret_repr} @{}({}) {{",
        name,
        params.join(", ")
    ));

    gen_body(module, f, false, Some("%env"));
}

/// The LLVM spelling of one parameter's attributes, including the leading
/// space, or `""` when the verifier proved nothing.
///
/// This is the only place the attribute words are written. A named function and
/// a lambda both go through [`parameters`], so neither can invent an attribute
/// the other would not emit.
fn attribute_text(attrs: Option<&ParamAttrs>) -> String {
    let Some(attrs) = attrs else {
        return String::new();
    };
    let mut text = String::new();
    if attrs.noalias {
        text.push_str(" noalias");
    }
    if attrs.nonnull {
        text.push_str(" nonnull");
    }
    if attrs.readonly {
        text.push_str(" readonly");
    }
    if let Some(align) = attrs.align {
        text.push_str(&format!(" align {align}"));
    }
    text
}

/// The parameter list of `f`, with the attributes the verifier proved.
///
/// A parameter whose index the table does not cover gets no attribute: the
/// conservative reading of a missing fact is "nothing was promised".
fn parameters(module: &Module, f: &HirFn) -> Vec<String> {
    let facts = module.param_attrs(f.file, &f.name, f.body.span.start);
    f.params
        .iter()
        .enumerate()
        .map(|(index, param)| {
            // A string parameter crosses by value, spelled the way a C front
            // end spells it: `ptr byval(%yashy_str)` to a caller-owned copy.
            // The `byval` attribute is what makes the backend lower it with
            // the target ABI's own classification (stack on SysV, reference
            // on Windows x64) instead of a register pointer a C caller does
            // not share: without it, a C caller of an exported function
            // passes the copy on the stack while the callee reads it from a
            // register. The spill below loads it back to a value, so the
            // body still sees the header by value.
            if matches!(param.ty.kind, TypeKind::Str) {
                format!(
                    "ptr byval(%yashy_str){} %arg{index}",
                    attribute_text(facts.and_then(|facts| facts.get(index)))
                )
            } else {
                format!(
                    "{}{} %arg{index}",
                    repr_type(&param.ty.kind),
                    attribute_text(facts.and_then(|facts| facts.get(index)))
                )
            }
        })
        .collect()
}

/// Record the fact behind every parameter attribute in the opt report (ALIAS-5).
///
/// The IR is written by [`parameters`] from the same `param_attrs` table, so a
/// reader can audit each promise the optimizer may rely on. A pointer whose
/// provenance is unknown has no entry in that table and gets no note, exactly
/// as it gets no attribute. An absent note is never taken as a promise.
fn note_attributes(module: &mut Module, f: &HirFn) {
    let Some(facts) = module
        .param_attrs(f.file, &f.name, f.body.span.start)
        .cloned()
    else {
        return;
    };
    for (index, param) in f.params.iter().enumerate() {
        let Some(attrs) = facts.get(index) else {
            continue;
        };
        if attrs.noalias {
            module.note(
                OptKind::Attribute,
                param.span,
                "noalias: ALIAS-1 — the parameter never escapes the body, so it is the unique live owner of its allocation",
                None,
            );
        }
        if attrs.nonnull {
            module.note(
                OptKind::Attribute,
                param.span,
                "nonnull: a *mut T has no null value in safe code",
                None,
            );
        }
        if attrs.readonly {
            module.note(
                OptKind::Attribute,
                param.span,
                "readonly: ALIAS-1 — the body never writes through the parameter and it does not escape",
                None,
            );
        }
        if let Some(align) = attrs.align {
            module.note(
                OptKind::Attribute,
                param.span,
                format!(
                    "align {align}: DET-5 — the pointee's ABI alignment from the shared layout table"
                ),
                None,
            );
        }
    }
}

/// Emit one C function declaration as an LLVM `declare`.
///
/// A `declare` is the whole contract: the symbol name, the return type and the
/// parameter types. Emitting a `define` here would be wrong in a way that links
/// — an empty body would silently replace the C function — so this function has
/// no path that produces a body.
pub fn gen_extern_decl(module: &mut Module, d: &HirExternDecl) {
    // The C boundary's spellings, not the internal ones: a `string` crosses as
    // a pointer to the header in both directions (see [`crate::ffi::c_type`]).
    let mut params: Vec<String> = d
        .params
        .iter()
        .map(|p| crate::ffi::c_type(&p.ty.kind))
        .collect();
    if d.variadic {
        params.push("...".to_string());
    }
    let ret = crate::ffi::c_type(&d.ret.kind);
    // The symbol, not the Yashy name: `link_name` is what makes a declaration
    // resolvable when the two differ.
    module.push(format!(
        "declare {ret} @{}({})",
        d.symbol(),
        params.join(", ")
    ));
}

/// Emit `f` as a `declare`, for a unit that calls it but does not define it.
///
/// When the driver splits a program into one LLVM module per source file, a
/// unit may call a function whose body is emitted by another unit. Only the
/// signature crosses the boundary: the `define` belongs to the file that wrote
/// the body. Parameter attributes are deliberately left off — they describe the
/// definition, and repeating them here would be a second place to keep in step.
///
/// The entry point is skipped: `main` is called by the operating system and
/// never by another unit, and its emitted signature is the OS's `i32(i32,
/// i8**)` rather than the Yashy one, so a declaration would be a lie.
///
/// Optimization attributes are deliberately left off — they describe the
/// definition, and repeating them here would be a second place to keep in
/// step. The one exception is `byval` on a string parameter: that is ABI,
/// not advice, and a call through this declaration must spell the parameter
/// the way the definition receives it.
pub fn gen_fn_decl(module: &mut Module, f: &HirFn) {
    if f.name == "main" || f.name.starts_with("__yashy_test_") {
        return;
    }
    let ret = fn_return_repr(&f.ret.kind);
    let params: Vec<String> = f
        .params
        .iter()
        .map(|param| {
            if matches!(param.ty.kind, TypeKind::Str) {
                "ptr byval(%yashy_str)".to_string()
            } else {
                repr_type(&param.ty.kind)
            }
        })
        .collect();
    module.push(format!(
        "declare {ret} @{}({})",
        crate::ir::fn_symbol(&f.name),
        params.join(", ")
    ));
}

/// Emit `f` as the program's entry point.
///
/// The C runtime starts a process by calling `main` and using its `int` return
/// as the exit status, so the entry point is always emitted as
/// `define i32 @main(i32 %argc, i8** %argv)` — whatever the Yashy signature
/// says:
///
/// * `fn main()` becomes an `i32` function whose `return` and fall-off-the-end
///   both yield 0. Emitting `void main` instead leaves the exit status as
///   whatever the last call happened to leave in the return register, which is
///   a real bug and not a theoretical one: `fn main() { print("hello"); }`
///   exits with the number of bytes its last runtime call returned, so adding a
///   `==` on strings to a program silently changed its exit code.
/// * `fn main() -> i64` keeps its `i64` body but truncates the result to `i32`
///   at every `return`, which is the width the operating system reads.
///
/// The two entry parameters are hidden: the Yashy surface is still `fn main()`,
/// and the checker rejects parameters on `main`. They exist only to hand the
/// process's argument vector to `yashy_args_init`, which stores it for
/// `args()`. A recursive call to `main` passes `0`/`null`, which the runtime
/// ignores because the first vector wins.
///
/// The checker rejects an entry point that returns anything else, so there is no
/// third case to write. `main`'s own name is left alone, so a recursive `main`
/// still resolves.
pub fn gen_main(module: &mut Module, f: &HirFn) {
    gen_fn_impl(module, f, true, &crate::ir::fn_symbol(&f.name));
}

/// Emit `f` as the program's entry point under an explicit symbol instead of
/// `@main`, keeping entry-point semantics (the `i32(i32, i8**)` signature and
/// the runtime initialisation). The test harness renames each test's `main` to
/// `__yashy_test_<n>` so many tests link into one harness binary.
pub fn gen_main_with_symbol(module: &mut Module, f: &HirFn, symbol: &str) {
    gen_fn_impl(module, f, true, symbol);
}

/// The shared body of [`gen_fn`] and [`gen_main`]: the only difference is
/// whether the signature and the terminators use the entry point's `i32`.
fn gen_fn_impl(module: &mut Module, f: &HirFn, entry_point: bool, symbol: &str) {
    let ret_repr = if entry_point {
        "i32".to_string()
    } else {
        fn_return_repr(&f.ret.kind)
    };
    let params: Vec<String> = if entry_point {
        // The C entry signature, hidden from the Yashy surface. `gen_body`
        // calls `yashy_args_init` with these names before lowering the body.
        vec!["i32 %argc".to_string(), "i8** %argv".to_string()]
    } else {
        parameters(module, f)
    };
    // A function that *receives* a function value keeps the calls it makes
    // through that value indirect.
    //
    // Inlining such a function into its caller would let the optimizer see
    // the value it was handed and fold the indirect call back into a direct
    // one. Yashy does not do that: a call through a function value is a call
    // through a function value, and the program is entitled to see it that
    // way — the same reason WebAssembly keeps `call_indirect` indirect. The
    // attribute is the only way to say so in LLVM IR.
    //
    // A function value held in a *local* binding is a different case and is
    // left alone: the optimizer can see the binding's value, and folding that
    // call is an ordinary optimization of an ordinary program.
    let attributes = if f
        .params
        .iter()
        .any(|param| matches!(param.ty.kind, TypeKind::Func(_, _)))
    {
        // A function value parameter stays opaque (see above); the policy may
        // not override that promise.
        " noinline".to_string()
    } else {
        module.inline_attribute(&f.name).to_string()
    };
    let linkage = if !entry_point && module.internal_functions() {
        "internal "
    } else {
        ""
    };
    let alignment = if !entry_point && module.internal_functions() {
        " align 64"
    } else {
        ""
    };
    module.push(format!(
        "define {linkage}{ret_repr} @{}({}){attributes}{alignment} {{",
        symbol,
        params.join(", ")
    ));
    gen_body(module, f, entry_point, None);
}

/// The body of a function: its parameter spills, its statements, and its
/// terminators.
///
/// The signature is the caller's business -- a named function and a lambda
/// have different ones -- but everything after the opening brace is the same
/// code, and keeping it in one place is what keeps the two from drifting.
///
/// `env` is the environment pointer a closure reads its captures from, when
/// the function is one. It is the SSA name the parameter was bound to.
fn gen_body(module: &mut Module, f: &HirFn, entry_point: bool, env: Option<&str>) {
    // The report is grouped by function, so the group opens before the first
    // instruction and closes after the terminator. A lambda is its own group.
    module.begin_fn_report(&f.name, f.file, f.span);
    // The `define` line's attributes were written by `parameters` just before
    // this body opened. Record their facts under the same function group so the
    // opt report explains every promise (ALIAS-5).
    note_attributes(module, f);
    if !module.inline_attribute(&f.name).is_empty() {
        if let Some(reason) = module.inline_reason(&f.name) {
            let reason = reason.to_string();
            module.note(OptKind::Inline, f.body.span, reason, None);
        }
    }
    {
        let mut ctx = FnCtx::new(module, f.ret.kind.clone());
        ctx.file = f.file;
        if ctx.module.escape_enabled() {
            // Classification is per function and reads only the HIR and the
            // verifier's facts; a lambda is its own function and gets its own
            // answer when its body is emitted.
            let placements = crate::escape::classify_sites(f, ctx.module.facts());
            ctx.placements = placements;
        }
        ctx.entry_point = entry_point;
        if entry_point {
            ctx.unit_terminator = "ret i32 0".to_string();
        }
        ctx.captures = f.captures.clone();
        ctx.capture_offsets = crate::env::capture_offsets(&f.captures);
        ctx.env = env.map(|name| name.to_string());
        ctx.begin_entry();
        if entry_point {
            // The process's streams leave text mode before the first statement,
            // so a C `printf` the program declares and a Yashy `print` write
            // the same bytes for a `\n`.
            ctx.push("call void @yashy_runtime_init()");
            // A manifest with `[capabilities]` installs the grant at entry,
            // before any Yashy statement can reach a capability-gated builtin.
            if let Some(global) = ctx.module.capability_global() {
                let global = global.to_string();
                ctx.push(format!("call void @yashy_capability_init(i8* {global})"));
            }
            // The process's vector is the only portable source of `args()`.
            // Stored once, before any Yashy statement can run; a recursive
            // `main` call passes a null pair and the runtime keeps this one.
            ctx.push("call void @yashy_args_init(i32 %argc, i8** %argv)");
        }
        let slots = ctx.alloc_params(f);
        for (index, (slot, param)) in slots.iter().zip(f.params.iter()).enumerate() {
            let repr = repr_type(&param.ty.kind);
            if matches!(param.ty.kind, TypeKind::Str) && !entry_point {
                // The parameter arrives as a pointer to the caller's copy
                // (see `parameters`); load the value the body works on.
                let loaded = ctx.tmp();
                ctx.push(format!("{loaded} = load {repr}, ptr %arg{index}"));
                ctx.push(format!("store {repr} {loaded}, ptr {slot}"));
            } else {
                ctx.push(format!("store {repr} %arg{index}, ptr {slot}"));
            }
        }

        let flow = gen_block(&mut ctx, &f.body);
        if flow == Flow::Fallthrough {
            run_defers(&mut ctx);
        }
        if flow != Flow::Return {
            if entry_point {
                ctx.push("ret i32 0");
            } else {
                match f.ret.kind {
                    TypeKind::Unit | TypeKind::Never => ctx.push("ret void"),
                    // A fallthrough in an aggregate-returning function can only
                    // come from code the checker let end without a value (a
                    // trailing `panic`); the block is unreachable, so `undef`
                    // is the honest constant. `0` is not a value of an
                    // aggregate type and does not assemble.
                    TypeKind::Str
                    | TypeKind::Ptr(_)
                    | TypeKind::CPtr(_)
                    | TypeKind::Map(_, _)
                    | TypeKind::Channel(_)
                    | TypeKind::Mutex
                    | TypeKind::Task(_)
                    | TypeKind::Slice(_)
                    | TypeKind::Tuple(_)
                    | TypeKind::Func(_, _)
                    | TypeKind::Option(_)
                    | TypeKind::Result(_, _)
                    | TypeKind::Struct(_)
                    | TypeKind::Enum(_) => {
                        ctx.push(format!("ret {} undef", repr_type(&f.ret.kind)))
                    }
                    _ => ctx.push(format!("ret {} 0", repr_type(&f.ret.kind))),
                }
            }
        }
        ctx.push("}");
        // Every alloca the body asked for lands here, directly after `entry:`.
        ctx.finish();
    }
    module.end_fn_report();
}
