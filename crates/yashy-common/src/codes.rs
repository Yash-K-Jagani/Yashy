//! Stable error codes and the catalog pages they name.
//!
//! A code is assigned where the diagnostic is built, never inferred from the
//! message text: two diagnostics that happen to share a sentence are not
//! necessarily the same mistake, and a code that changes when a message is
//! reworded is not stable.
//!
//! The long-form page is embedded with [`include_str!`], so the catalog is
//! available offline and a code without a page does not compile.

use crate::Json;

/// One entry in the error catalog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Code {
    /// The stable identifier: `E` followed by four digits.
    pub id: &'static str,
    /// A short name for the mistake.
    pub title: &'static str,
    /// One sentence explaining the mistake.
    pub summary: &'static str,
    /// The long-form page, embedded in the binary.
    pub page: &'static str,
}

/// A value or function name is not in scope.
pub const UNKNOWN_NAME: &str = "E0001";
/// A type name is not declared or imported.
pub const UNKNOWN_TYPE: &str = "E0002";
/// An expression's type does not match its context.
pub const TYPE_MISMATCH: &str = "E0100";
/// `==` or `!=` inside a comparison chain.
pub const CHAINED_EQUALITY: &str = "E0101";
/// A field default is not a literal or a `const` name.
pub const FIELD_DEFAULT_NOT_CONST: &str = "E0102";
/// A bitwise operator is applied to a non-integer (or non-bool for the logical forms).
pub const BITWISE_NOT_INTEGER: &str = "E0103";
/// A bitwise operator is applied to two different types.
pub const BITWISE_MIXED_TYPES: &str = "E0104";
/// A shift count is outside the valid range for the shifted type.
pub const SHIFT_OUT_OF_RANGE: &str = "E0105";
/// `repr(C)` is applied to something that has no C layout, or names a
/// representation that does not exist.
pub const REPR_NOT_ALLOWED: &str = "E0106";
/// `sizeof` or `alignof` names no type this program can see.
pub const SIZE_OF_UNKNOWN: &str = "E0107";
/// `offsetof` asks for a field of a type whose layout is not C's.
pub const OFFSET_OF_NOT_REPR_C: &str = "E0108";
/// A declaration writes the name before the type: `let x: int`.
pub const TYPE_AFTER_NAME: &str = "E0109";
/// A struct or enum variant has no such field.
pub const UNKNOWN_FIELD: &str = "E0200";
/// A struct literal or pattern leaves a field out.
pub const MISSING_FIELD: &str = "E0201";
/// A struct literal writes one field twice.
pub const DUPLICATE_FIELD: &str = "E0202";
/// A `Result` is used where its success value is expected.
pub const MISSING_QUESTION: &str = "E0300";
/// `?` propagates a failure kind the enclosing function cannot return.
pub const MIXED_TRY: &str = "E0301";
/// A `const` binding is assigned after its declaration.
pub const CONST_REASSIGNMENT: &str = "E0400";
/// A linear value is used after it was moved or freed.
pub const MOVED_VALUE: &str = "E0500";
/// A `switch` does not cover every case.
pub const NON_EXHAUSTIVE_MATCH: &str = "E0600";
/// A `switch` arm matches no value because an earlier arm covers it.
pub const UNREACHABLE_ARM: &str = "E0601";
/// A range pattern's bounds are not both `int` or both `char`, or `lo > hi`.
pub const BAD_RANGE_PATTERN: &str = "E0602";
/// An `if let` or `while let` pattern matches every value of its type.
pub const IRREFUTABLE_IF_LET: &str = "E0603";
/// `break` or `continue` names a label no enclosing loop has.
pub const UNKNOWN_LABEL: &str = "E0604";
/// Two nested loops carry the same label.
pub const DUPLICATE_LABEL: &str = "E0605";
/// A fixed-array pattern names the wrong elements: more than the array has,
/// fewer than it has with no `..`, or more than one `..`.
pub const BAD_ARRAY_PATTERN: &str = "E0606";
/// A `repr(packed)` field would sit at an offset its type cannot accept.
pub const PACKED_MISALIGNED_FIELD: &str = "E0607";
/// A call passes the wrong number of arguments.
pub const WRONG_ARGUMENT_COUNT: &str = "E0700";
/// A named argument names no parameter, or a positional argument follows a
/// named one.
pub const UNKNOWN_NAMED_ARGUMENT: &str = "E0701";
/// A parameter is given twice in one call.
pub const DUPLICATE_ARGUMENT: &str = "E0702";
/// Two things claim the same linker symbol: two `extern` declarations that
/// disagree about the signature, or a declaration and a function the program
/// defines.
pub const DUPLICATE_EXTERN_SYMBOL: &str = "E0900";
/// A `link_name` is misplaced or malformed.
pub const MALFORMED_EXTERN: &str = "E0901";
/// `...` is written where a variadic marker cannot appear.
pub const VARIADIC_MISPLACED: &str = "E0902";
/// A value with an aggregate layout crosses the C boundary by value.
pub const AGGREGATE_ACROSS_C: &str = "E0903";
/// An `extern` block names a calling convention this compiler cannot honour.
pub const UNSUPPORTED_C_ABI: &str = "E0904";
/// A linear value is never released.
pub const LEAK: &str = "E1000";
/// An arena-owned value crosses its block's boundary.
pub const ARENA_ESCAPE: &str = "E1003";
/// An arena-owned value is freed individually.
pub const ARENA_FREE: &str = "E1004";
/// An owning pointer was copied instead of moved.
pub const POINTER_COPY_WITHOUT_MOVE: &str = "E1005";
/// A value spread into a literal is used again afterwards.
pub const PARTIAL_MOVE: &str = "E1002";
/// A contract clause is not proved.
pub const CONTRACT: &str = "E1100";
/// Checked integer arithmetic is provably out of range.
pub const OVERFLOW: &str = "E1201";
/// Recursive calls reserve stack bytes that cannot fit a bounded frame.
pub const STACK_OVERFLOW: &str = "E1202";
/// A grapheme index is provably out of range.
pub const GRAPHEME_OOB: &str = "E1200";
/// A declared effect is exceeded by the body.
pub const EFFECT: &str = "E1300";
/// An unsafe call outside an unsafe function.
pub const UNSAFE_CALL: &str = "E1301";
/// A `pure fn` reads a nondeterministic source such as a clock or entropy.
pub const NONDETERMINISTIC_PURE: &str = "E1302";
/// A resource is released twice, or released in the wrong state.
pub const DOUBLE_CLOSE: &str = "E1400";
/// A package in the dependency graph cannot be located in its declared source.
pub const DEPENDENCY_SOURCE_MISSING: &str = "E1810";
/// No version of a registry package satisfies the manifest's requirement.
pub const DEPENDENCY_VERSION_MISSING: &str = "E1811";
/// A sandbox capability is denied: the program tried to touch a path, the
/// network or a child process outside its capability set.
pub const SANDBOX_DENIED: &str = "E1900";
/// A sandbox limit is breached: time, memory or output.
pub const SANDBOX_LIMIT: &str = "E1901";
/// A `yashy.toml` is outside the documented TOML subset, or names a key the
/// manifest does not have.
pub const MANIFEST_SYNTAX: &str = "E1800";
/// `yashy.lock` and `yashy.toml` disagree: a version, source or content hash
/// differs, or the lockfile is not the file the format describes.
pub const LOCKFILE_MISMATCH: &str = "E1802";
/// Package dependencies form a cycle, so there is no build order.
pub const DEPENDENCY_CYCLE: &str = "E1801";
/// A package is not in the local store and `--offline` forbids fetching it.
pub const OFFLINE_MISSING: &str = "E1803";
/// A package audit found a policy violation.
pub const AUDIT_FAILURE: &str = "E1804";
/// A package signature is missing, from an unknown key, or invalid.
pub const SIGNATURE_INVALID: &str = "E1805";
/// A package's SBOM is missing or disagrees with the package.
pub const SBOM_MISMATCH: &str = "E1806";
/// A package names a license or source outside the audit policy.
pub const POLICY_DENIED: &str = "E1807";
/// A call needs a capability the package did not grant.
pub const CAPABILITY_DENIED: &str = "E1808";
/// The registry index does not name the package being verified, or names a
/// different hash for it.
pub const REGISTRY_INDEX_MISMATCH: &str = "E1809";
/// A resource is used after it has been released.
pub const USE_AFTER_CLOSE: &str = "E1401";
/// A bare linear value is shared across a thread boundary.
pub const RACE: &str = "E1402";
/// A view was asked for a source whose storage the compiler cannot track.
pub const UNPROVED_VIEW_SOURCE: &str = "E1403";
/// A program with trust assumptions was verified without asking for the inventory.
pub const ASSUMPTION_NOT_REPORTED: &str = "E1404";
/// An operation that can expose uninitialised bytes was written outside `unsafe`.
pub const UNINITIALISED_ALLOC: &str = "E1405";
/// An FFI pointer was dereferenced outside an `unsafe` block.
pub const FFI_POINTER_DEREF: &str = "E1406";
/// A `const` or `let` binding is never read.
pub const UNUSED_BINDING: &str = "E2000";
/// `await` or `spawn` appears outside an `async fn`.
pub const AWAIT_OUTSIDE_ASYNC: &str = "E1700";
/// A `Task[T]` handle leaves the `scope` that owns it.
pub const TASK_ESCAPE: &str = "E1701";
/// A lock or linear resource is held across an `await`.
pub const HOLD_ACROSS_AWAIT: &str = "E1702";
/// An `async` method appears in a trait: traits have no async methods.
pub const ASYNC_TRAIT: &str = "E1703";
/// Two mutexes are locked in opposite orders in one function: a lock-order
/// inversion waits at once for each of two threads.
pub const LOCK_ORDER_INVERSION: &str = "E1704";
/// An `import` is never used.
pub const UNUSED_IMPORT: &str = "E2001";
/// A `Condvar.wait` whose observed generation did not come from
/// `generation()` on the same condvar in this function.
pub const CONDVAR_BARE_WAIT: &str = "E2004";
/// `impl Trait for Type` names a trait that is not declared.
pub const UNKNOWN_TRAIT: &str = "E1500";
/// Two impls of one trait for one type.
pub const CONFLICTING_IMPL: &str = "E1501";
/// An impl does not provide exactly the methods its trait declares.
pub const INCOMPLETE_IMPL: &str = "E1502";
/// An argument type does not satisfy a type parameter's bound, or a method
/// on a type parameter is not provided by any of its bounds.
pub const UNSATISFIED_BOUND: &str = "E1503";
/// A method name is provided by two trait impls for one type.
pub const AMBIGUOUS_METHOD: &str = "E1504";
/// A generic function or program is instantiated past its budget.
pub const INSTANTIATION_BUDGET: &str = "E1505";
/// A type path names a method that needs a receiver.
pub const METHOD_THROUGH_TYPE: &str = "E1506";
/// A method calling an associated function through a value.
pub const ASSOC_THROUGH_VALUE: &str = "E1507";
/// A type path names a function the type does not declare.
pub const UNKNOWN_ASSOCIATED_FN: &str = "E1508";
/// A generic type is used with the wrong number of type arguments.
pub const WRONG_TYPE_ARG_COUNT: &str = "E1509";
/// A declared type parameter is used by no field or payload.
pub const UNUSED_TYPE_PARAMETER: &str = "E1510";
/// A user trait carries type parameters.
pub const GENERIC_TRAIT: &str = "E1511";
/// An `object` writes a parent type: inheritance is not in the language.
pub const INHERITANCE: &str = "E1512";
/// An `impl Drop for T` block: there is no `Drop`.
pub const DROP_TRAIT: &str = "E1513";
/// A trait declares a field: traits are requirement sets with no state.
pub const TRAIT_STATE: &str = "E1514";
/// An operator is applied to a type with a same-named method: operators
/// cannot be overloaded.
pub const OPERATOR_OVERLOAD: &str = "E1515";
/// A type alias expands to a type that mentions the alias itself.
pub const RECURSIVE_ALIAS: &str = "E1519";
/// A constant expression overflowed an integer type.
pub const CONST_OVERFLOW: &str = "E1520";
/// A constant expression divided by zero.
pub const CONST_DIVISION_BY_ZERO: &str = "E1521";
/// A constant expression exceeded its step fuel.
pub const CONST_FUEL: &str = "E1522";
/// A constant expression recursed too deeply or called too many functions.
pub const CONST_RECURSION: &str = "E1523";
/// A constant expression named a run-time value.
pub const CONST_NOT_CONSTANT: &str = "E1524";
/// A compile-time assertion was false.
pub const CONST_ASSERT: &str = "E1525";
/// A float was used as a range bound.
pub const FLOAT_RANGE: &str = "E1518";
/// `in` was used with a container that has no membership method.
pub const MEMBERSHIP_UNSUPPORTED: &str = "E1516";
/// `is` is pointer identity or a variant test, never value equality.
pub const INVALID_IDENTITY: &str = "E1517";
/// A macro invocation matches no declared arm.
pub const MACRO_NO_MATCH: &str = "E1600";
/// Macro expansion exceeds the depth or size cap.
pub const MACRO_DEPTH: &str = "E1601";
/// A macro metavariable is malformed or names a fragment kind the input is not.
pub const MACRO_FRAGMENT: &str = "E1602";
/// Two macros share a name, or a macro collides with a function.
pub const MACRO_DUPLICATE: &str = "E1603";
/// A statement cannot be reached.
pub const UNREACHABLE_CODE: &str = "E2002";
/// A function parameter is never read.
pub const UNUSED_PARAMETER: &str = "E2003";
/// A doc comment is written where no item follows.
pub const DOC_COMMENT_MISPLACED: &str = "E2100";
/// `--target` names a triple this compiler does not emit for.
pub const UNSUPPORTED_TARGET: &str = "E2200";
/// The C toolchain for a cross target is not installed.
pub const TARGET_TOOLCHAIN_MISSING: &str = "E2201";
/// A `cfg` condition names a key the compiler does not define.
pub const UNKNOWN_CFG_KEY: &str = "E2202";
/// `cfg` is written where it cannot apply.
pub const CFG_MISPLACED: &str = "E2203";
/// A context pack was cut from a different workspace revision than expected.
pub const STALE_PACK_REVISION: &str = "E2204";
/// Modules import each other in a cycle.
pub const MODULE_CYCLE: &str = "E0802";
/// A non-`pub` item is used from another module.
pub const PRIVATE_ITEM: &str = "E0801";

/// Every R1 code, in catalog order.
pub const CODES: &[Code] = &[
    Code {
        id: UNKNOWN_NAME,
        title: "unknown name",
        summary: "A value or function name is not in scope.",
        page: include_str!("../../../docs/errors/E0001.md"),
    },
    Code {
        id: UNKNOWN_TYPE,
        title: "unknown type",
        summary: "A type name is not declared or imported.",
        page: include_str!("../../../docs/errors/E0002.md"),
    },
    Code {
        id: TYPE_MISMATCH,
        title: "type mismatch",
        summary: "An expression's type does not match its context.",
        page: include_str!("../../../docs/errors/E0100.md"),
    },
    Code {
        id: CHAINED_EQUALITY,
        title: "equality in a comparison chain",
        summary: "`==` and `!=` cannot appear in a chained comparison; write the two comparisons separately with `&&`.",
        page: include_str!("../../../docs/errors/E0101.md"),
    },
    Code {
        id: FIELD_DEFAULT_NOT_CONST,
        title: "field default is not constant",
        summary: "A struct field default must be a literal or a `const` name.",
        page: include_str!("../../../docs/errors/E0102.md"),
    },
    Code {
        id: BITWISE_NOT_INTEGER,
        title: "bitwise operand is not an integer",
        summary: "A bitwise operator was applied to a value that is not an integer.",
        page: include_str!("../../../docs/errors/E0103.md"),
    },
    Code {
        id: BITWISE_MIXED_TYPES,
        title: "bitwise operands have different types",
        summary: "A bitwise operator was applied to two integers of different types.",
        page: include_str!("../../../docs/errors/E0104.md"),
    },
    Code {
        id: SHIFT_OUT_OF_RANGE,
        title: "shift count out of range",
        summary: "A shift count is outside `0..bits` for the type being shifted.",
        page: include_str!("../../../docs/errors/E0105.md"),
    },
    Code {
        id: REPR_NOT_ALLOWED,
        title: "repr(C) is not allowed here",
        summary: "`repr(C)` was applied to a type that has no C layout, or named a representation that does not exist.",
        page: include_str!("../../../docs/errors/E0106.md"),
    },
    Code {
        id: SIZE_OF_UNKNOWN,
        title: "sizeof or alignof names no known type",
        summary: "`sizeof` and `alignof` take the name of a declared type.",
        page: include_str!("../../../docs/errors/E0107.md"),
    },
    Code {
        id: OFFSET_OF_NOT_REPR_C,
        title: "offsetof needs a repr(C) struct",
        summary: "`offsetof` takes a `repr(C)` struct and one of its fields.",
        page: include_str!("../../../docs/errors/E0108.md"),
    },
    Code {
        id: TYPE_AFTER_NAME,
        title: "the type is written before the name",
        summary: "A binding and a parameter write the type first: `let int x`, not `let x: int`.",
        page: include_str!("../../../docs/errors/E0109.md"),
    },
    Code {
        id: UNKNOWN_FIELD,
        title: "unknown field",
        summary: "A struct or enum variant has no such field.",
        page: include_str!("../../../docs/errors/E0200.md"),
    },
    Code {
        id: MISSING_FIELD,
        title: "missing field",
        summary: "A struct literal or pattern leaves a field out.",
        page: include_str!("../../../docs/errors/E0201.md"),
    },
    Code {
        id: DUPLICATE_FIELD,
        title: "duplicate field",
        summary: "A struct literal writes one field twice.",
        page: include_str!("../../../docs/errors/E0202.md"),
    },
    Code {
        id: MISSING_QUESTION,
        title: "missing `?`",
        summary: "A `Result` is used where its success value is expected.",
        page: include_str!("../../../docs/errors/E0300.md"),
    },
    Code {
        id: MIXED_TRY,
        title: "mixed `?`",
        summary: "`?` propagates a failure kind the enclosing function cannot return.",
        page: include_str!("../../../docs/errors/E0301.md"),
    },
    Code {
        id: CONST_REASSIGNMENT,
        title: "const reassignment",
        summary: "A `const` binding is assigned after its declaration.",
        page: include_str!("../../../docs/errors/E0400.md"),
    },
    Code {
        id: MOVED_VALUE,
        title: "moved value",
        summary: "A linear value is used after it was moved or freed.",
        page: include_str!("../../../docs/errors/E0500.md"),
    },
    Code {
        id: NON_EXHAUSTIVE_MATCH,
        title: "non-exhaustive match",
        summary: "A `switch` does not cover every case.",
        page: include_str!("../../../docs/errors/E0600.md"),
    },
    Code {
        id: UNREACHABLE_ARM,
        title: "unreachable switch arm",
        summary: "A `switch` arm matches no value because an earlier arm already covers it.",
        page: include_str!("../../../docs/errors/E0601.md"),
    },
    Code {
        id: BAD_RANGE_PATTERN,
        title: "invalid range pattern",
        summary: "A range pattern's bounds are not both `int` or both `char`, or its start is greater than its end.",
        page: include_str!("../../../docs/errors/E0602.md"),
    },
    Code {
        id: IRREFUTABLE_IF_LET,
        title: "`if let` pattern always matches",
        summary: "An `if let` or `while let` pattern matches every value of its type, so the branch or loop exit can never run.",
        page: include_str!("../../../docs/errors/E0603.md"),
    },
    Code {
        id: UNKNOWN_LABEL,
        title: "unknown loop label",
        summary: "`break` or `continue` names a label that no enclosing loop carries.",
        page: include_str!("../../../docs/errors/E0604.md"),
    },
    Code {
        id: DUPLICATE_LABEL,
        title: "duplicate loop label",
        summary: "Two loops nested inside each other carry the same label.",
        page: include_str!("../../../docs/errors/E0605.md"),
    },
    Code {
        id: BAD_ARRAY_PATTERN,
        title: "invalid fixed-array pattern",
        summary: "A fixed-array pattern names the wrong number of elements, or writes `..` more than once.",
        page: include_str!("../../../docs/errors/E0606.md"),
    },
    Code {
        id: PACKED_MISALIGNED_FIELD,
        title: "misaligned packed field",
        summary: "A field of a `repr(packed)` struct sits at a byte offset its type's alignment does not allow.",
        page: include_str!("../../../docs/errors/E0607.md"),
    },
    Code {
        id: WRONG_ARGUMENT_COUNT,
        title: "wrong argument count",
        summary: "A call passes the wrong number of arguments.",
        page: include_str!("../../../docs/errors/E0700.md"),
    },
    Code {
        id: UNKNOWN_NAMED_ARGUMENT,
        title: "unknown named argument",
        summary: "A named argument names no parameter of the callee, or a positional argument follows a named one.",
        page: include_str!("../../../docs/errors/E0701.md"),
    },
    Code {
        id: DUPLICATE_ARGUMENT,
        title: "duplicate argument",
        summary: "A parameter is given twice in one call.",
        page: include_str!("../../../docs/errors/E0702.md"),
    },
    Code {
        id: DUPLICATE_EXTERN_SYMBOL,
        title: "duplicate extern symbol",
        summary: "Two `extern` declarations resolve to one symbol with different signatures.",
        page: include_str!("../../../docs/errors/E0900.md"),
    },
    Code {
        id: MALFORMED_EXTERN,
        title: "malformed extern declaration",
        summary: "A `link_name` is written where it is not allowed, or is not a non-empty string.",
        page: include_str!("../../../docs/errors/E0901.md"),
    },
    Code {
        id: VARIADIC_MISPLACED,
        title: "misplaced variadic marker",
        summary: "`...` is written on a Yashy `fn`, in a function type, or somewhere other than the end of an `extern` declaration's parameters.",
        page: include_str!("../../../docs/errors/E0902.md"),
    },
    Code {
        id: AGGREGATE_ACROSS_C,
        title: "aggregate across the C boundary",
        summary: "A struct, array, `Option` or `Result` is passed to or returned from C by value, which is not the C ABI.",
        page: include_str!("../../../docs/errors/E0903.md"),
    },
    Code {
        id: UNSUPPORTED_C_ABI,
        title: "unsupported C ABI",
        summary: "An `extern` block names a calling convention that no target this compiler builds for provides.",
        page: include_str!("../../../docs/errors/E0904.md"),
    },
    Code {
        id: LEAK,
        title: "leaked linear value",
        summary: "A linear value is never released.",
        page: include_str!("../../../docs/errors/E1000.md"),
    },
    Code {
        id: PARTIAL_MOVE,
        title: "spread operand used after the literal",
        summary: "A value spread into a struct or array literal has been moved as a whole and cannot be used again.",
        page: include_str!("../../../docs/errors/E1002.md"),
    },
    Code {
        id: ARENA_ESCAPE,
        title: "arena value escapes its block",
        summary: "A value allocated inside an `arena { }` block is returned, stored in an outer binding, or handed to a thread.",
        page: include_str!("../../../docs/errors/E1003.md"),
    },
    Code {
        id: ARENA_FREE,
        title: "arena value freed individually",
        summary: "A value owned by an `arena { }` block is freed with `.free()`, but the block frees it all at exit.",
        page: include_str!("../../../docs/errors/E1004.md"),
    },
    Code {
        id: POINTER_COPY_WITHOUT_MOVE,
        title: "owning pointer copied without move",
        summary: "An owning pointer was copied from a binding without `move`, giving two owners to one allocation.",
        page: include_str!("../../../docs/errors/E1005.md"),
    },
    Code {
        id: CONTRACT,
        title: "undischarged contract",
        summary: "A contract clause is not proved.",
        page: include_str!("../../../docs/errors/E1100.md"),
    },
    Code {
        id: OVERFLOW,
        title: "provable integer overflow",
        summary: "Checked integer arithmetic always overflows.",
        page: include_str!("../../../docs/errors/E1201.md"),
    },
    Code {
        id: STACK_OVERFLOW,
        title: "recursive stack reservation",
        summary: "A recursive call cycle reserves stack_alloc bytes that cannot fit a bounded frame.",
        page: include_str!("../../../docs/errors/E1202.md"),
    },
    Code {
        id: EFFECT,
        title: "effect exceeded",
        summary: "A declared effect is exceeded by the body.",
        page: include_str!("../../../docs/errors/E1300.md"),
    },
    Code {
        id: UNSAFE_CALL,
        title: "unsafe call in a declared function",
        summary: "An `unsafe` call appears in a function that declared it would not make one.",
        page: include_str!("../../../docs/errors/E1301.md"),
    },
    Code {
        id: NONDETERMINISTIC_PURE,
        title: "nondeterministic pure function",
        summary: "A `pure fn` reads the clock or an entropy source, so its result is not a function of its arguments.",
        page: include_str!("../../../docs/errors/E1302.md"),
    },
    Code {
        id: DOUBLE_CLOSE,
        title: "double close",
        summary: "A resource is released twice, or released in the wrong state.",
        page: include_str!("../../../docs/errors/E1400.md"),
    },
    Code {
        id: USE_AFTER_CLOSE,
        title: "use after close",
        summary: "A resource is used after it has been released.",
        page: include_str!("../../../docs/errors/E1401.md"),
    },
    Code {
        id: RACE,
        title: "race",
        summary: "A bare linear value is shared across a thread boundary.",
        page: include_str!("../../../docs/errors/E1402.md"),
    },
    Code {
        id: UNPROVED_VIEW_SOURCE,
        title: "unproved view source",
        summary: "A view needs a binding the compiler can keep alive; a temporary or a field is not proved safe.",
        page: include_str!("../../../docs/errors/E1403.md"),
    },
    Code {
        id: ASSUMPTION_NOT_REPORTED,
        title: "assumption not reported",
        summary: "The program trusts something the verifier cannot see, but no inventory was requested.",
        page: include_str!("../../../docs/errors/E1404.md"),
    },
    Code {
        id: UNINITIALISED_ALLOC,
        title: "uninitialised allocation outside unsafe",
        summary: "`alloc_uninit` can expose bytes no program wrote, so it is only allowed inside an `unsafe` block.",
        page: include_str!("../../../docs/errors/E1405.md"),
    },
    Code {
        id: FFI_POINTER_DEREF,
        title: "FFI pointer dereference outside unsafe",
        summary: "A `*const` or `*mut` C pointer may only be read or written inside an `unsafe` block.",
        page: include_str!("../../../docs/errors/E1406.md"),
    },
    Code {
        id: UNUSED_BINDING,
        title: "unused binding",
        summary: "A `const` or `let` binding is never read.",
        page: include_str!("../../../docs/errors/E2000.md"),
    },
    Code {
        id: AWAIT_OUTSIDE_ASYNC,
        title: "await or spawn outside an async function",
        summary: "`await` and `spawn` may only appear inside an `async fn`.",
        page: include_str!("../../../docs/errors/E1700.md"),
    },
    Code {
        id: TASK_ESCAPE,
        title: "task handle escapes its scope",
        summary: "A `Task[T]` handle returned, stored, or collected outlives its `scope`.",
        page: include_str!("../../../docs/errors/E1701.md"),
    },
    Code {
        id: HOLD_ACROSS_AWAIT,
        title: "resource held across an await",
        summary: "A locked mutex or linear resource without a `defer` release is live at an `await`.",
        page: include_str!("../../../docs/errors/E1702.md"),
    },
    Code {
        id: ASYNC_TRAIT,
        title: "async method in a trait",
        summary: "A trait method may not be `async`; declare a synchronous method instead.",
        page: include_str!("../../../docs/errors/E1703.md"),
    },
    Code {
        id: LOCK_ORDER_INVERSION,
        title: "lock-order inversion",
        summary: "Two mutexes are locked in opposite orders in one function, so two threads can each hold one and wait for the other forever.",
        page: include_str!("../../../docs/errors/E1704.md"),
    },
    Code {
        id: MANIFEST_SYNTAX,
        title: "manifest syntax",
        summary: "`yashy.toml` is outside the documented TOML subset or names a key the manifest does not have.",
        page: include_str!("../../../docs/errors/E1800.md"),
    },
    Code {
        id: DEPENDENCY_CYCLE,
        title: "dependency cycle",
        summary: "Packages depend on each other in a cycle, so there is no build order.",
        page: include_str!("../../../docs/errors/E1801.md"),
    },
    Code {
        id: LOCKFILE_MISMATCH,
        title: "lockfile mismatch",
        summary: "`yashy.lock` and `yashy.toml` disagree; run `yashyc update`.",
        page: include_str!("../../../docs/errors/E1802.md"),
    },
    Code {
        id: OFFLINE_MISSING,
        title: "package missing from the offline store",
        summary: "A required package is not in the local store and `--offline` forbids fetching it.",
        page: include_str!("../../../docs/errors/E1803.md"),
    },
    Code {
        id: AUDIT_FAILURE,
        title: "package audit failure",
        summary: "A package violates an audit policy: it needs an exact pin, a supported source, no build script, and a declared license.",
        page: include_str!("../../../docs/errors/E1804.md"),
    },
    Code {
        id: SIGNATURE_INVALID,
        title: "invalid package signature",
        summary: "A package signature is missing, names an untrusted key, or does not match the artifact.",
        page: include_str!("../../../docs/errors/E1805.md"),
    },
    Code {
        id: SBOM_MISMATCH,
        title: "package SBOM mismatch",
        summary: "A package's SBOM is missing or does not describe the artifact it accompanies.",
        page: include_str!("../../../docs/errors/E1806.md"),
    },
    Code {
        id: CAPABILITY_DENIED,
        title: "capability not granted",
        summary: "A call needs a capability the package did not grant in its manifest.",
        page: include_str!("../../../docs/errors/E1808.md"),
    },
    Code {
        id: POLICY_DENIED,
        title: "package policy denial",
        summary: "A package names a license or source outside the project's audit policy.",
        page: include_str!("../../../docs/errors/E1807.md"),
    },
    Code {
        id: REGISTRY_INDEX_MISMATCH,
        title: "registry index mismatch",
        summary: "The registry index does not name the package being verified, or names a different hash for it.",
        page: include_str!("../../../docs/errors/E1809.md"),
    },
    Code {
        id: DEPENDENCY_SOURCE_MISSING,
        title: "dependency source missing",
        summary: "A dependency's declared path or lock entry does not name a readable package directory.",
        page: include_str!("../../../docs/errors/E1810.md"),
    },
    Code {
        id: DEPENDENCY_VERSION_MISSING,
        title: "dependency version not found",
        summary: "No non-yanked version of a registry package satisfies the manifest's requirement.",
        page: include_str!("../../../docs/errors/E1811.md"),
    },
    Code {
        id: SANDBOX_DENIED,
        title: "sandbox capability denied",
        summary: "A sandboxed program touched a path, the network or a child process outside its capability set.",
        page: include_str!("../../../docs/errors/E1900.md"),
    },
    Code {
        id: SANDBOX_LIMIT,
        title: "sandbox limit breached",
        summary: "A sandboxed program hit its time, memory or output limit.",
        page: include_str!("../../../docs/errors/E1901.md"),
    },
    Code {
        id: UNKNOWN_TRAIT,
        title: "unknown trait",
        summary: "`impl Trait for Type` names a trait that is not declared.",
        page: include_str!("../../../docs/errors/E1500.md"),
    },
    Code {
        id: CONFLICTING_IMPL,
        title: "conflicting trait impl",
        summary: "One trait has one implementation per type; a second one is refused.",
        page: include_str!("../../../docs/errors/E1501.md"),
    },
    Code {
        id: INCOMPLETE_IMPL,
        title: "incomplete trait impl",
        summary: "An `impl Trait for Type` does not provide exactly the methods its trait declares, with matching signatures.",
        page: include_str!("../../../docs/errors/E1502.md"),
    },
    Code {
        id: UNSATISFIED_BOUND,
        title: "unsatisfied bound",
        summary: "An argument type does not implement a type parameter's bound, or a method on a type parameter is not provided by any of its bounds.",
        page: include_str!("../../../docs/errors/E1503.md"),
    },
    Code {
        id: AMBIGUOUS_METHOD,
        title: "ambiguous method",
        summary: "Two trait impls for one type provide the same method, so the call has two targets.",
        page: include_str!("../../../docs/errors/E1504.md"),
    },
    Code {
        id: INSTANTIATION_BUDGET,
        title: "instantiation budget exceeded",
        summary: "A generic function or program is instantiated past its budget.",
        page: include_str!("../../../docs/errors/E1505.md"),
    },
    Code {
        id: METHOD_THROUGH_TYPE,
        title: "method called through a type",
        summary: "A type path names a method that needs a receiver; call it on a value.",
        page: include_str!("../../../docs/errors/E1506.md"),
    },
    Code {
        id: ASSOC_THROUGH_VALUE,
        title: "associated function called through a value",
        summary: "An associated function has no receiver; call it through the type.",
        page: include_str!("../../../docs/errors/E1507.md"),
    },
    Code {
        id: UNKNOWN_ASSOCIATED_FN,
        title: "unknown associated function",
        summary: "A type path names a function the type does not declare.",
        page: include_str!("../../../docs/errors/E1508.md"),
    },
    Code {
        id: WRONG_TYPE_ARG_COUNT,
        title: "wrong number of type arguments",
        summary: "A generic type is written with a different number of type arguments than it declares, or with none.",
        page: include_str!("../../../docs/errors/E1509.md"),
    },
    Code {
        id: UNUSED_TYPE_PARAMETER,
        title: "unused type parameter",
        summary: "A generic type declares a type parameter that no field or variant payload uses.",
        page: include_str!("../../../docs/errors/E1510.md"),
    },
    Code {
        id: GENERIC_TRAIT,
        title: "generic trait outside the standard library",
        summary: "A user trait may not carry type parameters; that spelling is reserved for the standard library's iterator protocol.",
        page: include_str!("../../../docs/errors/E1511.md"),
    },
    Code {
        id: INHERITANCE,
        title: "inheritance is not in the language",
        summary: "An `object` may not name a parent type; compose with an explicit field instead.",
        page: include_str!("../../../docs/errors/E1512.md"),
    },
    Code {
        id: DROP_TRAIT,
        title: "there is no Drop",
        summary: "Release is `defer` and `.free()`, never a drop hook.",
        page: include_str!("../../../docs/errors/E1513.md"),
    },
    Code {
        id: TRAIT_STATE,
        title: "a trait has no fields",
        summary: "A trait is a requirement set with no state; declare the field on a struct or object instead.",
        page: include_str!("../../../docs/errors/E1514.md"),
    },
    Code {
        id: OPERATOR_OVERLOAD,
        title: "operators cannot be overloaded",
        summary: "An operator is only defined for built-in types; call the method `a.add(b)` instead.",
        page: include_str!("../../../docs/errors/E1515.md"),
    },
    Code {
        id: FLOAT_RANGE,
        title: "a range needs integer or character bounds",
        summary: "A half-open float range has no total length, so float bounds are not ranges.",
        page: include_str!("../../../docs/errors/E1518.md"),
    },
    Code {
        id: RECURSIVE_ALIAS,
        title: "recursive type alias",
        summary: "A type alias cannot expand to a type that mentions itself.",
        page: include_str!("../../../docs/errors/E1519.md"),
    },
    Code {
        id: CONST_OVERFLOW,
        title: "constant overflow",
        summary: "A constant expression overflowed an integer type.",
        page: include_str!("../../../docs/errors/E1520.md"),
    },
    Code {
        id: CONST_DIVISION_BY_ZERO,
        title: "constant division by zero",
        summary: "A constant expression divided an integer by zero.",
        page: include_str!("../../../docs/errors/E1521.md"),
    },
    Code {
        id: CONST_FUEL,
        title: "constant evaluation out of fuel",
        summary: "A constant expression exceeded the compiler's step limit.",
        page: include_str!("../../../docs/errors/E1522.md"),
    },
    Code {
        id: CONST_RECURSION,
        title: "constant evaluation too deep",
        summary: "A constant expression exceeded its recursion depth or call limit.",
        page: include_str!("../../../docs/errors/E1523.md"),
    },
    Code {
        id: CONST_NOT_CONSTANT,
        title: "not a constant",
        summary: "A constant initializer or const fn call named a run-time value.",
        page: include_str!("../../../docs/errors/E1524.md"),
    },
    Code {
        id: CONST_ASSERT,
        title: "compile-time assertion failed",
        summary: "A `const_assert` condition evaluated to false at compile time.",
        page: include_str!("../../../docs/errors/E1525.md"),
    },
    Code {
        id: MEMBERSHIP_UNSUPPORTED,
        title: "membership is not defined for this container",
        summary: "`in` calls the container's `contains` method; this type has none.",
        page: include_str!("../../../docs/errors/E1516.md"),
    },
    Code {
        id: INVALID_IDENTITY,
        title: "invalid `is` comparison",
        summary: "`is` compares pointer addresses or tests an enum variant; use `==` for value equality.",
        page: include_str!("../../../docs/errors/E1517.md"),
    },
    Code {
        id: MACRO_NO_MATCH,
        title: "macro invocation matches no arm",
        summary: "A macro invocation names the macro but matches none of its arms.",
        page: include_str!("../../../docs/errors/E1600.md"),
    },
    Code {
        id: MACRO_DEPTH,
        title: "macro expansion limit exceeded",
        summary: "Macro expansion exceeded the depth or size cap.",
        page: include_str!("../../../docs/errors/E1601.md"),
    },
    Code {
        id: MACRO_FRAGMENT,
        title: "macro metavariable kind mismatch",
        summary: "A macro metavariable is malformed or names a fragment kind the input is not.",
        page: include_str!("../../../docs/errors/E1602.md"),
    },
    Code {
        id: MACRO_DUPLICATE,
        title: "duplicate macro name",
        summary: "Two macros share a name, or a macro name collides with a function.",
        page: include_str!("../../../docs/errors/E1603.md"),
    },
    Code {
        id: UNUSED_IMPORT,
        title: "unused import",
        summary: "An `import` is never used.",
        page: include_str!("../../../docs/errors/E2001.md"),
    },
    Code {
        id: CONDVAR_BARE_WAIT,
        title: "condvar wait without a generation",
        summary: "`Condvar.wait` was not given the value `generation()` returned on the same condvar, so the wait can return before any signal it was meant to sleep for.",
        page: include_str!("../../../docs/errors/E2004.md"),
    },
    Code {
        id: UNREACHABLE_CODE,
        title: "unreachable code",
        summary: "A statement cannot be reached.",
        page: include_str!("../../../docs/errors/E2002.md"),
    },
    Code {
        id: UNUSED_PARAMETER,
        title: "unused parameter",
        summary: "A function parameter is never read.",
        page: include_str!("../../../docs/errors/E2003.md"),
    },
    Code {
        id: DOC_COMMENT_MISPLACED,
        title: "doc comment with no item",
        summary: "A `///` doc comment must sit above an item, not a statement or the end of the file.",
        page: include_str!("../../../docs/errors/E2100.md"),
    },
    Code {
        id: MODULE_CYCLE,
        title: "import cycle",
        summary: "Modules import each other in a cycle, which has no loading order.",
        page: include_str!("../../../docs/errors/E0802.md"),
    },
    Code {
        id: PRIVATE_ITEM,
        title: "private item used from another module",
        summary: "A non-`pub` item or field is used outside its module.",
        page: include_str!("../../../docs/errors/E0801.md"),
    },
    Code {
        id: GRAPHEME_OOB,
        title: "grapheme index out of range",
        summary: "A `char_at` index is provably outside the string's cluster count.",
        page: include_str!("../../../docs/errors/E1200.md"),
    },
    Code {
        id: UNSUPPORTED_TARGET,
        title: "unsupported target",
        summary: "`--target` names a triple this compiler does not emit for.",
        page: include_str!("../../../docs/errors/E2200.md"),
    },
    Code {
        id: TARGET_TOOLCHAIN_MISSING,
        title: "target C toolchain missing",
        summary: "The C compiler a cross target needs is not installed.",
        page: include_str!("../../../docs/errors/E2201.md"),
    },
    Code {
        id: UNKNOWN_CFG_KEY,
        title: "unknown cfg key",
        summary: "A `cfg` condition names a key the compiler does not define.",
        page: include_str!("../../../docs/errors/E2202.md"),
    },
    Code {
        id: CFG_MISPLACED,
        title: "cfg in the wrong place",
        summary: "`cfg` guards an item, a block or a struct field, and nothing else.",
        page: include_str!("../../../docs/errors/E2203.md"),
    },
    Code {
        id: STALE_PACK_REVISION,
        title: "stale context pack revision",
        summary: "A context pack was cut from a different workspace revision than the caller expected.",
        page: include_str!("../../../docs/errors/E2204.md"),
    },
];

/// The catalog entry for `id`, if the code exists.
pub fn find(id: &str) -> Option<&'static Code> {
    CODES.iter().find(|code| code.id == id)
}

/// The catalog entry nearest to `id`, for a mistyped code.
///
/// This is the same distance rule the name suggestions use, so `E010` offers
/// `E0100` and an unrelated string offers nothing.
pub fn closest(id: &str) -> Option<&'static Code> {
    let candidate = crate::closest(id, CODES.iter().map(|code| code.id))?;
    find(&candidate)
}

/// The schema-v1 object behind `yashyc explain --json` and `sdk::explain`.
///
/// Both render this one value, so a library client and the command line cannot
/// grow different fields for the same code.
pub fn to_json(entry: &Code, yashy_version: &str) -> Json {
    let mut root = Json::object();
    root.set("schema_version", Json::number(1));
    root.set("tool", Json::string("explain"));
    root.set("yashy_version", Json::string(yashy_version));
    root.set("success", Json::bool(true));
    root.set("code", Json::string(entry.id));
    root.set("title", Json::string(entry.title));
    root.set("summary", Json::string(entry.summary));
    root.set("rule", Json::string(rule_for(entry.id)));
    root.set("page", Json::string(entry.page));
    root.set("docs_url", Json::string(docs_url(entry.id)));
    root
}

/// The public catalog page for a code.
pub fn docs_url(id: &str) -> String {
    format!("https://yashy.dev/errors/{id}")
}

/// Rules enforced by construction, each with the test file that proves it.
///
/// A rule in this table names a property of the language or the runtime
/// rather than a mistake a program can make, so no diagnostic code can fire
/// for it: there is no syntax for a violating program. Each entry names the
/// proof test (a workspace-relative path) that pins the property, and
/// `yashyc trace` reports a property rule whose proof is missing or does
/// not name the rule as an orphan, exactly as it reports a code without a
/// test. A code that can never fire is not enforcement; a proved property
/// is.
pub const PROPERTY_RULES: &[(&str, &str)] = &[
    ("ALIAS-4", "crates/yashy-codegen/tests/attributes.rs"),
    ("DET-2", "crates/yashy-driver/tests/deterministic.rs"),
    (
        "DET-3",
        "crates/yashy-driver/tests/programs/stdlib/ordered_map.ya",
    ),
    ("DET-5", "crates/yashy-driver/tests/layout.rs"),
];

/// The stable rule id a code enforces.
///
/// A rule groups the codes that answer the same question (`TYPE`, `OWN`,
/// `PAT`, ...) and numbers them within that family. Phase 9's traceability
/// matrix is built from this function, so a code without a rule is a test
/// failure rather than a silent gap.
pub fn rule_for(id: &str) -> &'static str {
    match id {
        UNKNOWN_NAME => "NAME-1",
        UNKNOWN_TYPE => "NAME-2",
        TYPE_MISMATCH => "TYPE-1",
        CHAINED_EQUALITY => "TYPE-2",
        FIELD_DEFAULT_NOT_CONST => "TYPE-3",
        BITWISE_NOT_INTEGER => "TYPE-4",
        BITWISE_MIXED_TYPES => "TYPE-5",
        SHIFT_OUT_OF_RANGE => "TYPE-6",
        REPR_NOT_ALLOWED => "TYPE-7",
        SIZE_OF_UNKNOWN => "TYPE-8",
        OFFSET_OF_NOT_REPR_C => "TYPE-9",
        TYPE_AFTER_NAME => "TYPE-10",
        UNKNOWN_FIELD => "FIELD-1",
        MISSING_FIELD => "FIELD-2",
        DUPLICATE_FIELD => "FIELD-3",
        MISSING_QUESTION => "TRY-1",
        MIXED_TRY => "TRY-2",
        CONST_REASSIGNMENT => "MUT-1",
        MOVED_VALUE => "OWN-1",
        LEAK => "OWN-2",
        PARTIAL_MOVE => "OWN-3",
        ARENA_ESCAPE => "OWN-4",
        ARENA_FREE => "OWN-5",
        POINTER_COPY_WITHOUT_MOVE => "ALIAS-1",
        NON_EXHAUSTIVE_MATCH => "PAT-1",
        UNREACHABLE_ARM => "PAT-2",
        BAD_RANGE_PATTERN => "PAT-3",
        IRREFUTABLE_IF_LET => "PAT-4",
        UNKNOWN_LABEL => "PAT-5",
        DUPLICATE_LABEL => "PAT-6",
        BAD_ARRAY_PATTERN => "PAT-7",
        PACKED_MISALIGNED_FIELD => "LAYOUT-1",
        WRONG_ARGUMENT_COUNT => "CALL-1",
        UNKNOWN_NAMED_ARGUMENT => "CALL-2",
        DUPLICATE_ARGUMENT => "CALL-3",
        PRIVATE_ITEM => "VIS-1",
        MODULE_CYCLE => "VIS-2",
        DUPLICATE_EXTERN_SYMBOL => "FFI-1",
        MALFORMED_EXTERN => "FFI-2",
        VARIADIC_MISPLACED => "FFI-3",
        AGGREGATE_ACROSS_C => "FFI-4",
        UNSUPPORTED_C_ABI => "FFI-5",
        CONTRACT => "CONTRACT-1",
        GRAPHEME_OOB => "RUNTIME-1",
        OVERFLOW => "RUNTIME-2",
        STACK_OVERFLOW => "RUNTIME-3",
        EFFECT => "EFFECT-1",
        UNSAFE_CALL => "EFFECT-2",
        NONDETERMINISTIC_PURE => "DET-1",
        DOUBLE_CLOSE => "THREAD-1",
        USE_AFTER_CLOSE => "THREAD-2",
        RACE => "THREAD-3",
        UNPROVED_VIEW_SOURCE => "ALIAS-3",
        ASSUMPTION_NOT_REPORTED => "ALIAS-5",
        UNINITIALISED_ALLOC => "DET-4",
        FFI_POINTER_DEREF => "ALIAS-2",
        UNKNOWN_TRAIT => "TRAIT-1",
        CONFLICTING_IMPL => "TRAIT-2",
        INCOMPLETE_IMPL => "TRAIT-3",
        UNSATISFIED_BOUND => "TRAIT-4",
        AMBIGUOUS_METHOD => "TRAIT-5",
        INSTANTIATION_BUDGET => "TRAIT-6",
        METHOD_THROUGH_TYPE => "TRAIT-7",
        ASSOC_THROUGH_VALUE => "TRAIT-8",
        UNKNOWN_ASSOCIATED_FN => "TRAIT-9",
        WRONG_TYPE_ARG_COUNT => "TRAIT-10",
        UNUSED_TYPE_PARAMETER => "TRAIT-11",
        GENERIC_TRAIT => "TRAIT-12",
        INHERITANCE => "TRAIT-13",
        DROP_TRAIT => "TRAIT-14",
        TRAIT_STATE => "TRAIT-15",
        OPERATOR_OVERLOAD => "TRAIT-16",
        FLOAT_RANGE => "RANGE-1",
        RECURSIVE_ALIAS => "TYPE-11",
        CONST_OVERFLOW => "CONST-1",
        CONST_DIVISION_BY_ZERO => "CONST-2",
        CONST_FUEL => "CONST-3",
        CONST_RECURSION => "CONST-4",
        CONST_NOT_CONSTANT => "CONST-5",
        CONST_ASSERT => "CONST-6",
        MEMBERSHIP_UNSUPPORTED => "IN-1",
        INVALID_IDENTITY => "ID-1",
        MACRO_NO_MATCH => "MACRO-1",
        MACRO_DEPTH => "MACRO-2",
        MACRO_FRAGMENT => "MACRO-3",
        MACRO_DUPLICATE => "MACRO-4",
        AWAIT_OUTSIDE_ASYNC => "ASYNC-1",
        TASK_ESCAPE => "ASYNC-2",
        HOLD_ACROSS_AWAIT => "ASYNC-3",
        ASYNC_TRAIT => "ASYNC-4",
        LOCK_ORDER_INVERSION => "ASYNC-5",
        MANIFEST_SYNTAX => "PKG-1",
        DEPENDENCY_CYCLE => "PKG-2",
        LOCKFILE_MISMATCH => "PKG-3",
        OFFLINE_MISSING => "PKG-4",
        AUDIT_FAILURE => "PKG-5",
        SIGNATURE_INVALID => "PKG-6",
        SBOM_MISMATCH => "PKG-7",
        POLICY_DENIED => "PKG-8",
        CAPABILITY_DENIED => "PKG-9",
        REGISTRY_INDEX_MISMATCH => "PKG-10",
        DEPENDENCY_SOURCE_MISSING => "PKG-11",
        DEPENDENCY_VERSION_MISSING => "PKG-12",
        SANDBOX_DENIED => "SANDBOX-1",
        SANDBOX_LIMIT => "SANDBOX-2",
        UNUSED_BINDING => "LINT-1",
        UNUSED_IMPORT => "LINT-2",
        CONDVAR_BARE_WAIT => "LINT-5",
        UNREACHABLE_CODE => "LINT-3",
        UNUSED_PARAMETER => "LINT-4",
        DOC_COMMENT_MISPLACED => "DOC-1",
        UNSUPPORTED_TARGET => "CFG-1",
        TARGET_TOOLCHAIN_MISSING => "CFG-2",
        UNKNOWN_CFG_KEY => "CFG-3",
        CFG_MISPLACED => "CFG-4",
        STALE_PACK_REVISION => "CTX-1",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_code_has_a_unique_id_and_an_embedded_page() {
        let mut seen = std::collections::HashSet::new();
        for code in CODES {
            assert!(seen.insert(code.id), "duplicate code {}", code.id);
            assert!(
                code.id.len() == 5 && code.id.starts_with('E'),
                "code {} is not E plus four digits",
                code.id
            );
            assert!(!code.title.is_empty(), "{} has no title", code.id);
            assert!(!code.summary.is_empty(), "{} has no summary", code.id);
            assert!(
                code.page.starts_with("# "),
                "{} has no Markdown heading",
                code.id
            );
            assert!(
                code.page.contains(code.id),
                "{}'s page does not name the code",
                code.id
            );
            assert!(
                code.page.contains("## Cause")
                    && code.page.contains("## Example")
                    && code.page.contains("## Fix"),
                "{}'s page is missing cause, example, or fix",
                code.id
            );
        }
    }

    #[test]
    fn find_returns_the_entry_and_unknown_codes_are_none() {
        assert_eq!(find("E0001").map(|code| code.title), Some("unknown name"));
        assert_eq!(find("E0100").map(|code| code.title), Some("type mismatch"));
        assert!(find("E9999").is_none());
        assert!(find("0100").is_none());
    }

    #[test]
    fn every_code_names_a_rule() {
        let mut seen = std::collections::HashSet::new();
        for code in CODES {
            let rule = rule_for(code.id);
            assert!(!rule.is_empty(), "{} has no rule id", code.id);
            assert!(
                rule.contains('-'),
                "{}'s rule `{rule}` is not FAMILY-N",
                code.id
            );
            assert!(seen.insert(rule), "{} reuses rule {rule}", code.id);
        }
        assert_eq!(rule_for("E9999"), "");
    }

    #[test]
    fn a_near_miss_offers_the_nearest_code() {
        assert_eq!(closest("E010").map(|code| code.id), Some("E0100"));
        assert!(closest("E9999").is_none());
        assert!(closest("not-a-code").is_none());
    }

    #[test]
    fn the_docs_url_is_the_catalog_page() {
        assert_eq!(docs_url("E0100"), "https://yashy.dev/errors/E0100");
    }
}
