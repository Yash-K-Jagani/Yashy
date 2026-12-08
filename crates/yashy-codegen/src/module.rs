//! The LLVM module being assembled: accumulated IR lines, interned string
//! globals, and the temporary counter.
//!
//! This is a plain text builder, deliberately not an AST: M0–M2 emits LLVM
//! IR as text and hands it to `clang` as a subprocess (the master plan's
//! "No LLVM build dependency" constraint), so the only structure the
//! backend needs is "the lines so far, in order".

use std::collections::{BTreeMap, HashMap, HashSet};

use yashy_common::{FileId, ParamFacts, Span};
use yashy_sema::{HirExternDecl, TypeKind};

use crate::ir::{enum_niche_variant, repr_type};

/// The DWARF spelling of a value's type, for the debug-build variable marker.
///
/// Only the kinds the driver can name exactly are spelled. A tuple, slice,
/// map, task or closure has no `DIType` in the emitted table yet, so it answers
/// `None` and the variable is left out of the debug info instead of being
/// described as something it is not.
pub fn debug_tag(kind: &TypeKind) -> Option<String> {
    let tag = match kind {
        TypeKind::I64 | TypeKind::CInt(64) => "int".to_string(),
        TypeKind::F64 | TypeKind::CFloat(64) => "float".to_string(),
        TypeKind::Bool => "bool".to_string(),
        TypeKind::Char | TypeKind::CUInt(8) => "char".to_string(),
        TypeKind::Str => "string".to_string(),
        TypeKind::Ptr(_) | TypeKind::CPtr(_) => "ptr".to_string(),
        TypeKind::Struct(name) => format!("struct {name}"),
        TypeKind::Enum(name) => format!("enum {name}"),
        TypeKind::Option(inner) => format!("option<{}>", debug_tag(&inner.kind)?),
        TypeKind::Result(ok, err) => {
            format!("result<{},{}>", debug_tag(&ok.kind)?, debug_tag(&err.kind)?)
        }
        _ => return None,
    };
    Some(tag)
}

/// One variant of a user-declared enum, as the backend needs it.
///
/// The field list is flattened in source order and carries the LLVM
/// representation of each payload field, because the aggregate layout is
/// `{ i8, <variant 0 fields>, <variant 1 fields>, ... }`. A unit variant has no
/// fields and contributes no struct members, but it still consumes a tag, so
/// the variant's *index* is its tag and its first *field* is found by counting
/// the fields of the variants before it.
#[derive(Clone, Debug)]
pub struct VariantRepr {
    /// The variant's source name, which is what a pattern spells.
    pub name: String,
    /// The payload fields in source order: `(field name, type)`. The name is
    /// `None` for a positional field and `Some` for a named one, which is what
    /// lets a `case Rect { w, h }` pattern find its field. The type is kept,
    /// not only its representation, because a nested pattern asks what the
    /// payload *is* -- `A(Some(1))` has to know the field is an `Option`.
    pub fields: Vec<(Option<String>, TypeKind)>,
}

/// A user-declared enum, as the backend needs it.
#[derive(Clone, Debug)]
pub struct EnumRepr {
    /// The variants, in declaration order: the index is the tag.
    pub variants: Vec<VariantRepr>,
    /// Whether the declaration asked for `repr(C)`, which makes the tag a C
    /// `int` instead of one byte.
    pub repr_c: bool,
}

/// The decision class one entry in an optimization report names.
///
/// The set is closed because the report is a schema, not a log: an agent that
/// reads `--opt-report=json` switches on these words. A new kind is a new
/// schema field, so it is added here with its spelling in one place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptKind {
    /// A slice, fixed-array or view index kept its bounds check.
    Bounds,
    /// An integer operation kept its overflow, division or shift check.
    Overflow,
    /// An allocation reached the runtime allocator without a promotion
    /// decision (promotion disabled, or a builtin that is never promoted).
    Alloc,
    /// A `call` to a C function, which has no body in this module.
    NotInlined,
    /// Escape analysis placed the allocation in the frame or a block arena.
    Promoted,
    /// Escape analysis ran and could not prove the allocation stays put.
    NotPromoted,
    /// A parameter attribute emitted from a verifier-proved fact (ALIAS-1/2/5).
    Attribute,
    /// The inliner policy decided to ask LLVM to inline or not inline a callee.
    Inline,
}

impl OptKind {
    /// The spelling the report uses.
    pub fn name(self) -> &'static str {
        match self {
            OptKind::Bounds => "bounds",
            OptKind::Overflow => "overflow",
            OptKind::Alloc => "alloc",
            OptKind::NotInlined => "not-inlined",
            OptKind::Promoted => "promoted",
            OptKind::NotPromoted => "not-promoted",
            OptKind::Attribute => "attribute",
            OptKind::Inline => "inline",
        }
    }
}

/// One reason a check or allocation survived into the emitted program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OptNote {
    /// Which decision the note explains.
    pub kind: OptKind,
    /// The expression or allocation's span, in the enclosing function's file.
    pub span: Span,
    /// Why the decision went this way.
    pub reason: String,
    /// What a programmer could change, or `None` when nothing would help.
    pub fix: Option<String>,
}

/// One function's entries in an optimization report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FnOptReport {
    /// The function's source name; empty for a lambda.
    pub name: String,
    /// The file the function was written in.
    pub file: FileId,
    /// The function's own span.
    pub span: Span,
    /// The decisions, in the order the body was lowered.
    pub items: Vec<OptNote>,
}

/// Everything one emission learned, in source order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OptReport {
    /// Only functions that have something to say appear here.
    pub functions: Vec<FnOptReport>,
}

/// A module under construction.
pub struct Module {
    /// The body lines accumulated by `push`, in emission order.
    lines: Vec<String>,
    /// Interned string globals, keyed by the literal's bytes. Identical byte
    /// slices share one name; keying a `BTreeMap` by the content makes lookup
    /// logarithmic and makes `finish`'s emission order independent of first
    /// use. The value is the struct global's name. The bytes live in a
    /// separate global named `@.str.N.data`; the struct global holds the
    /// refcount, length, capacity, and a pointer to them.
    strings: BTreeMap<Vec<u8>, String>,
    /// Literals emitted while interning is disabled, in first-use order. They
    /// share [`Module::next_string`] with the interned map so the two sets of
    /// names cannot collide.
    uninterned: Vec<(Vec<u8>, String)>,
    /// The next `@.str.N` index. It advances for every emitted global, interned
    /// or not, so a name is unique whether or not identical bytes share it.
    next_string: usize,
    /// Whether identical literals share one global; see
    /// [`Module::set_intern`].
    intern: bool,
    /// Module-level named type definitions: `(name, field reps)`. These are
    /// hoisted out of any function body and emitted at the top of the module,
    /// because a `%struct.X = type { … }` line inside a `define` block is not
    /// valid LLVM IR.
    named_types: Vec<(String, String)>,
    /// User-declared enums by name, in declaration order. This is the table
    /// the tag and payload lookups need: the pattern side is handed only a
    /// variant's spelling, so the declaration order has to come from here.
    enums: HashMap<String, EnumRepr>,
    /// The `source_filename` the driver wants reported in the header.
    source_filename: String,
    /// The triple this module is emitted for, and the layout that goes with
    /// it. Both are one fact: see [`Module::set_target`].
    target: &'static str,
    /// Proof facts from the verifier: spans whose checks may be elided.
    facts: yashy_common::ProofFacts,
    /// Whether floating-point multiply-add contraction is allowed; see
    /// [`Module::set_fp_contract`].
    fp_contract: bool,
    /// Whether non-escaping allocations may be promoted; see
    /// [`Module::set_escape`].
    escape: bool,
    /// Whether named functions are emitted `internal`; see
    /// [`Module::set_internal_functions`].
    internal_functions: bool,
    /// Whether statement spans are embedded as comment markers for the driver's
    /// debug-metadata pass. Off by default so normal IR is byte-identical.
    debug_locations: bool,
    /// The index the next `%tN` temporary will use.
    next_value: u32,
    /// Functions the lowering synthesized, in creation order. They cannot be
    /// appended to `lines` while the function that wanted them is still being
    /// emitted, so they are queued here and flushed after every checked
    /// function has closed.
    synthesized: Vec<Vec<String>>,
    /// The index the next `@yashy_thread_entry_N` will use. One entry is
    /// synthesized per `thread_spawn` site, so the argument struct's shape is
    /// already known when the entry is written.
    next_thread_entry: u32,
    /// The index the next `@yashy_guard_entry_N` will use. One thunk is
    /// synthesized per `guard` site, so the argument struct's shape is already
    /// known when the thunk is written.
    next_guard_entry: u32,
    /// A suffix appended to every synthesized symbol name.
    ///
    /// Empty for a whole-program module, whose names are the ones the golden
    /// IR records. When the driver splits a program into one module per source
    /// file, each unit gets its own tag: two files may both use the same
    /// function as a value, and both would otherwise define `@__fnvalue_f` and
    /// fail to link. The tag is the unit's own index, so it is stable across
    /// runs and byte-identical on every host.
    unit_tag: String,
    /// Top-level function signatures, used when a function name is used as a
    /// value. The key is the source name; the value is the parameter and return
    /// types the thunk must reproduce.
    fn_signatures: HashMap<String, (Vec<TypeKind>, TypeKind)>,
    /// Thunks already synthesized for top-level functions, keyed by source
    /// name. A function used as a value more than once shares one thunk.
    fn_value_thunks: HashMap<String, String>,
    /// The field types of every declared struct, keyed by the struct's name.
    ///
    /// The backend needs them to know which fields of a struct own a
    /// reference: a `string` field is a reference the struct has to release,
    /// and the field's *representation* (`i8*`) is the same as a raw
    /// pointer's, so the representation alone cannot say which is which.
    struct_fields: HashMap<String, Vec<TypeKind>>,
    /// The field names of every declared struct, in declaration order.
    ///
    /// A struct pattern names its fields, so a destructuring bind needs the
    /// name-to-index resolution the enum variants already have through
    /// `VariantRepr.fields`. The types alone cannot give it: two fields of
    /// the same type are indistinguishable by position.
    struct_field_names: HashMap<String, Vec<String>>,
    /// The emission order of a declared struct's fields, as declaration
    /// indices. Identity for a declared representation; largest-first for a
    /// plain struct. Name- and declaration-based consumers translate through
    /// [`Module::field_index`] before touching the emitted aggregate.
    struct_field_order: HashMap<String, Vec<usize>>,
    /// The LLVM function attribute and its report reason, keyed by Yashy name.
    inline_attributes: HashMap<String, (String, &'static str)>,
    /// The capability grant string global, when the program declared grants.
    capability_global: Option<String>,
    /// The index the next `@__lambda_N` will use.
    ///
    /// A lambda has no name in the source, so the backend gives it one: the
    /// index is unique in the module, which is all a symbol has to be.
    next_lambda: u32,
    /// Where the module's lines go while a capture is open.
    ///
    /// A lambda's body is written while another function's body is still open,
    /// and a `define` cannot be written inside a function. The capture
    /// diverts the lines into a buffer that is closed into one complete
    /// `define` block and queued as a synthesized function.
    ///
    /// The buffers are a stack, not one buffer: a lambda may contain another
    /// lambda, and the inner one's body must not swallow the outer one's.
    captures: Vec<Vec<String>>,
    /// Whether string refcounts in this module are atomic.
    ///
    /// Set once, from the checked program's "any spawn?" bit; see
    /// `HirProgram::uses_threads`. Kept on the module because every function's
    /// [`FnCtx`](crate::FnCtx) is built from it and the answer must not differ
    /// between two functions in one module.
    atomic_strings: bool,
    /// Whether the `async` pass generated poll functions for this module.
    ///
    /// Set by the pass; read when a function is emitted so `--no-opt=async`
    /// disables suspension and drives every `await` inline.
    async_enabled: bool,
    /// Whether the `bounds` pass may delete a proved index's runtime
    /// check. Set by the pass; read at each slice index so
    /// `--no-opt=bounds` keeps every check.
    bounds_enabled: bool,
    /// C declarations by name, so a call can tell an extern callee from a user
    /// function and apply the boundary rules (spec §8.1).
    externs: HashMap<String, HirExternDecl>,
    /// The linker symbols already declared, so two declarations that name one
    /// symbol emit one `declare`.
    extern_symbols: HashSet<String>,
    /// Whether decision notes are collected; see [`Module::set_report`].
    report: bool,
    /// The functions whose bodies are open, innermost last. A lambda is lowered
    /// while its enclosing function is still open, so notes need a stack.
    open_reports: Vec<FnOptReport>,
    /// Completed reports, in the order their functions closed.
    reports: Vec<FnOptReport>,
}

impl Module {
    /// An empty module.
    pub fn new() -> Self {
        let mut module = Self {
            lines: Vec::new(),
            strings: BTreeMap::new(),
            uninterned: Vec::new(),
            next_string: 0,
            intern: true,
            named_types: Vec::new(),
            enums: HashMap::new(),
            source_filename: "main.ya".to_string(),
            target: host_target_triple(),
            facts: yashy_common::ProofFacts::empty(),
            fp_contract: false,
            escape: false,
            internal_functions: false,
            debug_locations: false,
            next_value: 0,
            synthesized: Vec::new(),
            next_thread_entry: 0,
            next_guard_entry: 0,
            unit_tag: String::new(),
            fn_signatures: HashMap::new(),
            fn_value_thunks: HashMap::new(),
            struct_fields: HashMap::new(),
            struct_field_names: HashMap::new(),
            struct_field_order: HashMap::new(),
            inline_attributes: HashMap::new(),
            capability_global: None,
            next_lambda: 0,
            captures: Vec::new(),
            atomic_strings: false,
            async_enabled: true,
            bounds_enabled: true,
            externs: HashMap::new(),
            extern_symbols: HashSet::new(),
            report: false,
            open_reports: Vec::new(),
            reports: Vec::new(),
        };

        // `io.Error` is a language builtin, so its layout is emitted in every
        // module. `define_enum` is idempotent, so this is safe even when no
        // program uses it; it is what makes `%enum.io.Error` appear eagerly,
        // matching the checker's builtin enum table.
        let variants: Vec<VariantRepr> = yashy_sema::ty::IO_ERROR_VARIANTS
            .iter()
            .map(|name| VariantRepr {
                name: (*name).to_string(),
                fields: Vec::new(),
            })
            .collect();
        module.define_enum("io.Error", variants, false);
        let codec_variants: Vec<VariantRepr> = yashy_sema::ty::CODEC_ERROR_VARIANTS
            .iter()
            .map(|name| VariantRepr {
                name: (*name).to_string(),
                fields: if *name == "BadField" {
                    vec![(None, TypeKind::I64)]
                } else {
                    Vec::new()
                },
            })
            .collect();
        module.define_enum("codec.CodecError", codec_variants, false);
        module
    }

    /// Record a C declaration for this module's call sites.
    ///
    /// Emission of the `declare` itself is `gen_extern_decl`'s job; this is the
    /// lookup table the call lowering needs, and it is separate because a
    /// backend test may lower a call without going through `emit_program`.
    pub fn add_extern_decl(&mut self, decl: HirExternDecl) {
        self.externs.insert(decl.name.clone(), decl);
    }

    /// Claim a linker symbol, returning whether it is the first claim.
    ///
    /// Two `extern` declarations that name one symbol are the same C function
    /// described twice, so the `declare` is emitted for the first and the second
    /// only records its Yashy name in [`Module::add_extern_decl`].
    pub fn mark_extern_symbol(&mut self, symbol: &str) -> bool {
        self.extern_symbols.insert(symbol.to_string())
    }

    /// The C declaration named `name`, when the program declared one.
    pub fn extern_decl(&self, name: &str) -> Option<&HirExternDecl> {
        self.externs.get(name)
    }

    /// Allow floating-point contraction in this module.
    ///
    /// When this is on, a floating-point multiply and add/subtract are emitted
    /// with LLVM's `contract` fast-math flag, which lets the backend fuse them
    /// into one multiply-add. It is off by default because a fused multiply-add
    /// rounds once where `a * b + c` rounds twice — that is where the speed
    /// comes from, and why it changes what a program prints. The decision and
    /// its reasoning live in [`crate::CodegenOptions`]; this is only the carrier
    /// the per-instruction emitter reads.
    pub fn set_fp_contract(&mut self, allowed: bool) {
        self.fp_contract = allowed;
    }

    /// Whether contraction is allowed; read by the binary-operation emitter.
    pub fn fp_contract(&self) -> bool {
        self.fp_contract
    }

    /// Allow or refuse promotion of non-escaping allocations.
    ///
    /// Read once per function when its [`FnCtx`](crate::FnCtx) is built; see
    /// [`crate::CodegenOptions::escape`].
    pub fn set_escape(&mut self, enabled: bool) {
        self.escape = enabled;
    }

    /// Whether promotion is enabled; read when a function's context is built.
    pub fn escape_enabled(&self) -> bool {
        self.escape
    }

    /// Emit named functions with `internal` linkage (whole-program
    /// executable builds only; see [`crate::CodegenOptions::internal_functions`]).
    pub fn set_internal_functions(&mut self, enabled: bool) {
        self.internal_functions = enabled;
    }

    /// Whether named functions carry internal linkage.
    pub fn internal_functions(&self) -> bool {
        self.internal_functions
    }

    /// Allow or refuse the async pass's poll generation.
    pub fn set_async(&mut self, enabled: bool) {
        self.async_enabled = enabled;
    }

    /// Whether poll generation is enabled; read when a function is emitted.
    pub fn async_enabled(&self) -> bool {
        self.async_enabled
    }

    /// The verifier's facts, for a pass that reads them alongside the HIR.
    pub fn facts(&self) -> &yashy_common::ProofFacts {
        &self.facts
    }

    /// Set the `source_filename` reported in the module header.
    pub fn set_source_filename(&mut self, name: &str) {
        self.source_filename = name.to_string();
    }

    /// The triple the IR header and its data layout are written for.
    ///
    /// The triple and the layout are set together because they are one fact:
    /// a module whose header says `aarch64-apple-darwin` and whose layout is
    /// the COFF one is not a cross build, it is a miscompile waiting for an
    /// aligned load. The driver passes the same value here that it passes to
    /// `clang --target`, so the two can never disagree.
    pub fn set_target(&mut self, target: &'static str) {
        self.target = target;
    }

    /// The triple this module is being emitted for.
    pub fn target(&self) -> &'static str {
        self.target
    }
    ///
    /// A second call for the same name is ignored, so every struct literal of
    /// one struct shares one `%struct.Name` definition regardless of which
    /// function emitted it.
    pub fn set_facts(&mut self, facts: yashy_common::ProofFacts) {
        self.facts = facts;
    }

    /// Whether a span was proven safe by the verifier.
    pub fn is_proven(&self, span: Span) -> bool {
        self.facts.is_proven(span)
    }

    /// Allow or refuse deletion of proved bounds checks.
    ///
    /// Read at each slice index; see [`crate::CodegenOptions::bounds`].
    pub fn set_bounds(&mut self, enabled: bool) {
        self.bounds_enabled = enabled;
    }

    /// Whether proved bounds checks may be deleted.
    pub fn bounds_enabled(&self) -> bool {
        self.bounds_enabled
    }

    /// Whether the verifier proved the shift count at `span` inside `0..bits`.
    pub fn is_shift_proven(&self, span: Span) -> bool {
        self.facts.is_shift_proven(span)
    }

    /// Turn decision-note collection on or off.
    ///
    /// Off for an ordinary build: the notes exist to explain a build, and
    /// nothing in the emitted IR reads them. `emit_program_with_notes` turns it
    /// on before the first body is lowered.
    pub fn set_report(&mut self, enabled: bool) {
        self.report = enabled;
    }

    /// Whether the emitter is collecting decision notes.
    pub fn reporting(&self) -> bool {
        self.report
    }

    /// Open a report for the function whose body is about to be lowered.
    pub fn begin_fn_report(&mut self, name: &str, file: FileId, span: Span) {
        if self.report {
            self.open_reports.push(FnOptReport {
                name: name.to_string(),
                file,
                span,
                items: Vec::new(),
            });
        }
    }

    /// Close the innermost open function's report.
    pub fn end_fn_report(&mut self) {
        if let Some(report) = self.open_reports.pop() {
            self.reports.push(report);
        }
    }

    /// Record one decision against the innermost open function.
    ///
    /// A note outside a function is dropped: the report is grouped by function,
    /// and a note with no group would be a schema entry the reader cannot act
    /// on. Emitting a body is the only caller, so this is a guard, not a case.
    pub fn note(
        &mut self,
        kind: OptKind,
        span: Span,
        reason: impl Into<String>,
        fix: Option<String>,
    ) {
        if !self.report {
            return;
        }
        if let Some(report) = self.open_reports.last_mut() {
            report.items.push(OptNote {
                kind,
                span,
                reason: reason.into(),
                fix,
            });
        }
    }

    /// Take the finished report, in source order.
    ///
    /// Functions close in emission order, which a lambda inverts (a lambda
    /// closes before the function that contains it). Source order is the
    /// reading order and is stable across runs, so it is restored here.
    pub fn take_opt_report(&mut self) -> OptReport {
        let mut functions = std::mem::take(&mut self.reports);
        functions.sort_by_key(|f| (f.file.index(), f.span.start));
        OptReport { functions }
    }

    /// The parameter attributes the verifier proved for a function.
    ///
    /// HIR has no function id, so the identity is the one the verifier itself
    /// uses: the file, the name and the start of the body. A lambda's name is
    /// empty, which is why the body start is part of the key.
    ///
    /// `None` means no fact was proved, and the caller must emit no attribute.
    /// This is the single table both named functions and lambdas consult.
    pub fn param_attrs(&self, file: FileId, name: &str, body_start: u32) -> Option<&ParamFacts> {
        self.facts.params(file, name, body_start)
    }

    pub fn define_named_type(&mut self, name: &str, fields: Vec<String>) {
        self.define_named_type_body(name, format!("{{ {} }}", fields.join(", ")));
    }

    /// Define a named type from its whole body spelling (`{ i8, i64 }`, or
    /// a bare `i8*` for a niche enum, whose value is the pointer itself).
    pub fn define_named_type_body(&mut self, name: &str, body: String) {
        if !self.named_types.iter().any(|(n, _)| n == name) {
            self.named_types.push((name.to_string(), body));
        }
    }

    /// Define a user enum's aggregate type and record its variants.
    ///
    /// The layout is `{ i8, <variant 0 payload>, <variant 1 payload>, … }`,
    /// flattened in declaration order. A unit variant contributes no members
    /// but still owns a tag, so the tag is the variant's index while a
    /// payload's first member is found by counting the fields before it.
    /// Defining the name twice is a no-op, matching [`Self::define_named_type`].
    ///
    /// A `repr(C)` enum's tag is an `i32`, because a C `enum` is an `int`; the
    /// declaration's variants are all fieldless, so the aggregate is `{ i32 }`.
    ///
    /// A niche enum (see [`enum_niche_variant`]) defines no aggregate at
    /// all: its named type is the pointer payload's own representation, so
    /// the unit variant is null and the payload variant is the pointer.
    pub fn define_enum(&mut self, name: &str, variants: Vec<VariantRepr>, repr_c: bool) {
        if self.enums.contains_key(name) {
            return;
        }
        if !repr_c {
            if let Some(payload_index) = enum_niche_variant(&variants) {
                let pointer_ty = variants[payload_index].fields[0].1.clone();
                self.define_named_type_body(&format!("%enum.{name}"), repr_type(&pointer_ty));
                self.enums
                    .insert(name.to_string(), EnumRepr { variants, repr_c });
                return;
            }
        }
        let mut fields = vec![if repr_c { "i32" } else { "i8" }.to_string()];
        for variant in &variants {
            for (_, ty) in &variant.fields {
                fields.push(repr_type(ty));
            }
        }
        self.define_named_type(&format!("%enum.{name}"), fields);
        self.enums
            .insert(name.to_string(), EnumRepr { variants, repr_c });
    }

    /// The variants of the enum `ty` names, or `None` when `ty` is not one.
    pub fn enum_variants(&self, ty: &TypeKind) -> Option<&[VariantRepr]> {
        match ty {
            TypeKind::Enum(name) => self.enums.get(name).map(|e| e.variants.as_slice()),
            _ => None,
        }
    }

    /// The IR type of `ty`'s tag.
    ///
    /// `Option` and `Result` are Yashy's own tagged structs, whose tag is one
    /// byte; a user enum's tag is one byte too, unless the declaration asked
    /// for C's layout, where it is a C `int`.
    pub fn tag_type(&self, ty: &TypeKind) -> &'static str {
        match ty {
            TypeKind::Enum(name) => match self.enums.get(name) {
                Some(info) if info.repr_c => "i32",
                _ => "i8",
            },
            _ => "i8",
        }
    }

    /// Append one line of IR to the module body.
    pub fn push(&mut self, line: impl Into<String>) {
        match self.captures.last_mut() {
            Some(buffer) => buffer.push(line.into()),
            None => self.lines.push(line.into()),
        }
    }

    /// Turn statement-span markers on. Called only by the debug-emitting entry
    /// point; a normal build leaves the flag off and emits no comments.
    pub fn set_debug_locations(&mut self, enabled: bool) {
        self.debug_locations = enabled;
    }

    /// Embed a source span as a comment marker. The driver's metadata pass
    /// reads these and attaches `!dbg` to the next instruction line, so the
    /// emitter never has to write LLVM metadata syntax itself.
    ///
    /// The marker goes through [`Module::push`] rather than straight into
    /// `lines`: a lambda's body is lowered into a capture buffer, and a marker
    /// that escaped that buffer would attach the lambda's first statement to
    /// the enclosing function's next instruction.
    pub fn note_span(&mut self, file: yashy_common::FileId, span: yashy_common::Span) {
        if !self.debug_locations || span == yashy_common::Span::SYNTHETIC {
            return;
        }
        self.push(format!(
            "; yashy-loc:{}:{}:{}",
            file.index(),
            span.start,
            span.end
        ));
    }

    /// Embed a variable marker for a parameter or a `let` binding.
    ///
    /// The driver's metadata pass turns the marker into one `DILocalVariable`
    /// plus the `llvm.dbg.declare` call that binds it to `slot`. The tag is a
    /// DWARF spelling the pass understands; a tag it has no DI type for is
    /// dropped rather than guessed at, because a variable whose debug type is
    /// wrong is worse than a variable a debugger does not show.
    pub fn note_var(&mut self, name: &str, slot: &str, arg: Option<usize>, tag: &str) {
        if !self.debug_locations {
            return;
        }
        let kind = match arg {
            Some(index) => format!("arg:{index}"),
            None => "local".to_string(),
        };
        // Names are identifiers and slots are `%slotN`, so `:` is a safe
        // separator; the tag is last and may contain a space (`struct Point`).
        self.push(format!("; yashy-var:{kind}:{name}:{slot}:{tag}"));
    }

    /// Start diverting the module's lines into a fresh buffer.
    ///
    /// A lambda's body is lowered while the function that contains it is
    /// still open, and a `define` block cannot be written inside a function.
    /// The capture collects the lines so they can be closed into one block and
    /// queued as a synthesized function.
    pub fn begin_capture(&mut self) {
        self.captures.push(Vec::new());
    }

    /// Stop diverting and return the lines collected so far.
    ///
    /// An empty stack means no capture was open, which is a caller error
    /// rather than a program error; the empty list is the harmless answer.
    pub fn end_capture(&mut self) -> Vec<String> {
        self.captures.pop().unwrap_or_default()
    }

    /// The next lambda index, for `@__lambda_N`.
    pub fn next_lambda(&mut self) -> u32 {
        let index = self.next_lambda;
        self.next_lambda += 1;
        index
    }

    /// How many body lines have been pushed so far.
    ///
    /// A caller uses this to remember a position it will later insert at; see
    /// [`Module::insert_lines`].
    pub fn line_count(&self) -> usize {
        match self.captures.last() {
            Some(buffer) => buffer.len(),
            None => self.lines.len(),
        }
    }

    /// Insert `lines` before `index`, shifting everything after it down.
    ///
    /// This is how the allocas gathered while lowering a function body reach
    /// the entry block: the body is lowered in one pass with each `alloca`
    /// diverted into a buffer, and the buffer is spliced in at the remembered
    /// position once the function is finished.
    pub fn insert_lines(&mut self, index: usize, lines: Vec<String>) {
        match self.captures.last_mut() {
            Some(buffer) => {
                buffer.splice(index..index, lines);
            }
            None => {
                self.lines.splice(index..index, lines);
            }
        }
    }

    /// Intern `bytes` as a static string global, returning its name.
    ///
    /// Identical byte slices share one global: the second `intern_string`
    /// of `b"hi"` returns the same `@.str.0` and emits nothing new. Two
    /// globals are emitted per literal: a NUL-terminated `[N x i8]` byte
    /// array named `@.str.N.data` (`b"a"` becomes `[2 x i8] c"a\00"`), and
    /// the `%yashy_str` struct that points at it with refcount -1, so the
    /// literal is never freed. Every byte outside printable ASCII, plus `"`
    /// and `\`, is escaped as `\XX` so the definition is pure ASCII.
    pub fn intern_string(&mut self, bytes: &[u8]) -> String {
        if self.intern {
            if let Some(name) = self.strings.get(bytes) {
                return name.clone();
            }
            let name = format!("@.str.{}", self.next_string);
            self.next_string += 1;
            self.strings.insert(bytes.to_vec(), name.clone());
            return name;
        }
        let name = format!("@.str.{}", self.next_string);
        self.next_string += 1;
        self.uninterned.push((bytes.to_vec(), name.clone()));
        name
    }

    /// Record the byte-array global that names the program's capability
    /// grants, and return its name for the entry call.
    pub fn set_capability_global(&mut self, name: String) {
        self.capability_global = Some(name);
    }

    pub fn capability_global(&self) -> Option<&str> {
        self.capability_global.as_deref()
    }

    /// Turn literal interning on or off; see [`crate::pass::apply_intern`].
    ///
    /// Off means every call gets its own global, so two identical literals are
    /// two objects. The bytes are identical either way; only the sharing
    /// changes.
    pub fn set_intern(&mut self, intern: bool) {
        self.intern = intern;
    }

    /// The byte-array body of a string global: everything after `@.str.N.data = `.
    fn data_body(bytes: &[u8]) -> String {
        let mut escaped = String::with_capacity(bytes.len() * 4 + 2);
        for &byte in bytes {
            match byte {
                // Printable ASCII except the two characters that would end
                // or escape the LLVM `c"..."` literal.
                0x20..=0x7e if byte != b'"' && byte != b'\\' => escaped.push(byte as char),
                _ => escaped.push_str(&format!("\\{byte:02X}")),
            }
        }
        // The NUL terminator counts toward the array length.
        let length = bytes.len() + 1;
        format!("private unnamed_addr constant [{length} x i8] c\"{escaped}\\00\"")
    }

    /// The `%yashy_str` struct body of a string global: everything after
    /// `@.str.N = `. A literal is *static* — refcount -1, so a release is a
    /// no-op and the bytes are never freed — with its length and capacity
    /// written down and a pointer to the `@.str.N.data` byte array. The
    /// array's address *is* the address of its first byte, so the data
    /// pointer is the global itself, with no `getelementptr` to spell. The
    /// trailing inline buffer is unused: a literal's bytes always live in the
    /// byte array, so the runtime never sees `data` point inside the header.
    fn struct_body(bytes: &[u8], data_name: &str) -> String {
        let len = bytes.len() as i64;
        format!("private unnamed_addr constant %yashy_str {{ i64 -1, i64 {len}, i64 {len}, i8* {data_name}, [24 x i8] zeroinitializer }}")
    }

    /// The next SSA temporary, `%t0`, `%t1`, …
    pub fn next_value(&mut self) -> String {
        let name = format!("%t{}", self.next_value);
        self.next_value += 1;
        name
    }

    /// Record a struct's field types, so the backend knows which of them own a
    /// reference.
    pub fn add_struct_fields(&mut self, name: &str, fields: Vec<TypeKind>) {
        self.struct_fields.insert(name.to_string(), fields);
    }

    /// Record a struct's field names, so a destructuring pattern can find a
    /// field's index by name.
    pub fn add_struct_field_names(&mut self, name: &str, fields: Vec<String>) {
        self.struct_field_names.insert(name.to_string(), fields);
    }

    /// Record the emission order of a struct's fields.
    pub fn add_struct_field_order(&mut self, name: &str, order: Vec<usize>) {
        self.struct_field_order.insert(name.to_string(), order);
    }

    /// Record the LLVM function attribute and report reason chosen by policy.
    pub fn set_inline_attribute(&mut self, name: &str, reason: String, attribute: &'static str) {
        self.inline_attributes
            .insert(name.to_string(), (reason, attribute));
    }

    /// The inliner policy's attribute for `name`, or `""` when none was chosen.
    pub fn inline_attribute(&self, name: &str) -> &'static str {
        self.inline_attributes
            .get(name)
            .map(|(_, attribute)| *attribute)
            .unwrap_or("")
    }

    /// Why the policy chose that attribute, for the opt report.
    pub fn inline_reason(&self, name: &str) -> Option<&str> {
        self.inline_attributes
            .get(name)
            .map(|(reason, _)| reason.as_str())
    }

    /// The emitted aggregate index of a field known by its declaration index.
    /// An unknown struct keeps the identity: synthesized aggregates are not
    /// reordered, and a missing table must not invent a permutation.
    pub fn field_index(&self, name: &str, declaration: usize) -> usize {
        self.struct_field_order
            .get(name)
            .and_then(|order| order.iter().position(|&index| index == declaration))
            .unwrap_or(declaration)
    }

    /// The field types of a struct, or an empty list when it is not known.
    pub fn struct_fields(&self, name: &str) -> &[TypeKind] {
        self.struct_fields
            .get(name)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// The field names of a struct, in declaration order, or an empty list
    /// when the struct is not known.
    pub fn struct_field_names(&self, name: &str) -> &[String] {
        self.struct_field_names
            .get(name)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// The next thread-entry index, for `@yashy_thread_entry_N`.
    pub fn next_thread_entry(&mut self) -> u32 {
        let index = self.next_thread_entry;
        self.next_thread_entry += 1;
        index
    }

    /// The next guard-entry index, for `@yashy_guard_entry_N`.
    pub fn next_guard_entry(&mut self) -> u32 {
        let index = self.next_guard_entry;
        self.next_guard_entry += 1;
        index
    }

    /// Set the suffix every synthesized symbol name carries.
    ///
    /// Empty for a whole-program module. A driver that emits one module per
    /// source file passes the unit's index, so two files can each own a thunk
    /// for the same function without colliding at link time.
    pub fn set_unit_tag(&mut self, tag: &str) {
        self.unit_tag = tag.to_string();
    }

    /// `base` with this module's unit tag appended, the spelling every
    /// synthesized symbol uses.
    pub fn tagged(&self, base: &str) -> String {
        if self.unit_tag.is_empty() {
            base.to_string()
        } else {
            format!("{base}{}", self.unit_tag)
        }
    }

    /// Record one top-level function's signature.
    ///
    /// The table is separate from the emitted `define` because a function can
    /// be used as a value before its body is emitted, and a thunk needs the
    /// parameter and return representations without re-reading the HIR.
    pub fn add_fn_signature(&mut self, name: &str, params: Vec<TypeKind>, ret: TypeKind) {
        self.fn_signatures.insert(name.to_string(), (params, ret));
    }

    /// The `@__fnvalue_<name>` thunk that turns a top-level function into a
    /// `{ i8* code, i8* env }` value, synthesizing it on first use.
    ///
    /// The thunk's first parameter is the environment pointer the indirect
    /// call always passes; a top-level function has no environment, so the
    /// thunk ignores it and calls the real function directly. The name is
    /// stable per source function, so two uses share one definition.
    ///
    /// `None` means the name is not a recorded top-level function (a builtin,
    /// a local, or a typo); the caller lowers that to a zero value rather than
    /// inventing a symbol.
    pub fn fn_value_thunk(&mut self, name: &str) -> Option<String> {
        if let Some(thunk) = self.fn_value_thunks.get(name) {
            return Some(thunk.clone());
        }
        let (params, ret) = self.fn_signatures.get(name)?.clone();
        let thunk = self.tagged(&format!("__fnvalue_{name}"));
        let ret_repr = if matches!(ret, TypeKind::Unit | TypeKind::Never) {
            "void".to_string()
        } else {
            repr_type(&ret)
        };

        let mut params_ir = Vec::with_capacity(params.len());
        for (index, param) in params.iter().enumerate() {
            // String parameters arrive by value (`byval`) to a caller-owned
            // copy, exactly as at the definition (see `parameters` in
            // fn_gen); the thunk forwards that pointer unchanged.
            if matches!(param, TypeKind::Str) {
                params_ir.push(format!("ptr byval(%yashy_str) %arg{index}"));
            } else {
                params_ir.push(format!("{} %arg{index}", repr_type(param)));
            }
        }
        let signature = if params_ir.is_empty() {
            "i8* %env".to_string()
        } else {
            format!("i8* %env, {}", params_ir.join(", "))
        };

        let mut lines = vec![
            format!("define {ret_repr} @{thunk}({signature}) {{"),
            "entry:".to_string(),
        ];
        // The callee is a Yashy function, so its symbol carries the prefix
        // that keeps it apart from the C library's names.
        let callee = crate::ir::fn_symbol(name);
        if ret_repr == "void" {
            lines.push(format!("  call void @{callee}({})", params_ir.join(", ")));
            lines.push("  ret void".to_string());
        } else {
            lines.push(format!(
                "  %result = call {ret_repr} @{callee}({})",
                params_ir.join(", ")
            ));
            lines.push(format!("  ret {ret_repr} %result"));
        }
        lines.push("}".to_string());
        self.add_synthesized_function(lines);
        self.fn_value_thunks.insert(name.to_string(), thunk.clone());
        Some(thunk)
    }

    /// Choose the reference-count pair every string operation in this module
    /// uses.
    ///
    /// Called once, before any function is emitted: a program that spawns a
    /// thread can share a string with it from anywhere, so the whole module
    /// pays for atomics; a program with no spawn keeps M3's plain calls.
    pub fn set_atomic_strings(&mut self, atomic: bool) {
        self.atomic_strings = atomic;
    }

    /// Whether this module uses the atomic reference-count pair.
    pub fn atomic_strings(&self) -> bool {
        self.atomic_strings
    }

    /// Queue a complete `define` block for emission after the checked
    /// functions.
    pub fn add_synthesized_function(&mut self, lines: Vec<String>) {
        self.synthesized.push(lines);
    }

    /// Take every queued function, leaving the queue empty.
    pub fn take_synthesized_functions(&mut self) -> Vec<Vec<String>> {
        std::mem::take(&mut self.synthesized)
    }

    /// Intern `bytes` and return the operand that names its **static**
    /// `yashy_str` global: the global itself, since a `string` value is a
    /// pointer to the struct and `@.str.N` is already that pointer.
    ///
    /// This replaces the M3 interim, where a string literal was a bare
    /// `[N x i8]` global and the value was a `getelementptr` into it. Every
    /// `string` value is now a pointer to an `yashy_str`, and a literal is
    /// never freed, which is what refcount -1 says.
    pub fn intern_bytes_ptr(&mut self, bytes: &[u8]) -> String {
        self.intern_string(bytes)
    }

    /// Finish the module: the fixed header, the string globals, the body.
    pub fn finish(&self) -> String {
        let triple = self.target;
        let mut out = String::new();
        out.push_str("; Generated by the Yashy compiler. Do not edit.\n");
        out.push_str(&format!("source_filename = \"{}\"\n", self.source_filename));
        out.push_str(&format!(
            "target datalayout = \"{}\"\n",
            data_layout(triple)
        ));
        out.push_str(&format!("target triple = \"{triple}\"\n"));
        out.push('\n');
        // The refcounted string value: refcount, byte length, capacity, data.
        // `-1` in the refcount means static (a literal, never freed); a field
        // order and width that match `struct yashy_str` in the runtime, which
        // is what lets one layout describe a value on both sides of a call.
        out.push_str("%yashy_str = type { i64, i64, i64, i8*, [24 x i8] }\n");
        for (name, body) in &self.named_types {
            out.push_str(&format!("{name} = type {body}\n"));
        }
        out.push('\n');
        out.push_str("declare void @yashy_print_str(i8*)\n");
        out.push_str("declare void @yashy_print_line_str(i8*)\n");
        out.push_str("declare void @yashy_print_line_stderr(i8*)\n");
        out.push_str("declare void @yashy_print_i64(i64)\n");
        out.push_str("declare void @yashy_print_f64(double)\n");
        out.push_str("declare i8* @yashy_alloc(i64, i64)\n");
        out.push_str("declare i8* @yashy_alloc_uninit(i64, i64)\n");
        out.push_str("declare void @yashy_free(i8*)\n");
        out.push_str("declare i8* @yashy_arena_new()\n");
        out.push_str("declare i8* @yashy_arena_alloc(i8*, i64, i64)\n");
        out.push_str("declare void @yashy_arena_free_all(i8*)\n");
        // The slice half of ledger L1's M6 block. Declared up front for the
        // same reason as the string set: an unused `declare` is legal IR.
        out.push_str("declare void @yashy_slice_reserve(ptr, i64, i64)\n");
        out.push_str("declare void @yashy_slice_push(ptr, ptr, i64)\n");
        out.push_str("declare i64 @yashy_slice_get(ptr, i64, ptr, i64)\n");
        out.push_str("declare i64 @yashy_slice_pop(ptr, ptr, i64)\n");
        out.push_str("declare i64 @yashy_slice_set(ptr, i64, ptr, i64)\n");
        out.push_str("declare i64 @yashy_slice_insert(ptr, i64, ptr, i64)\n");
        out.push_str("declare i64 @yashy_slice_remove(ptr, i64, ptr, i64)\n");
        out.push_str("declare void @yashy_slice_clear(ptr)\n");
        out.push_str("declare void @yashy_slice_clear_strings(ptr)\n");
        out.push_str("declare void @yashy_slice_reverse(ptr, i64)\n");
        out.push_str("declare void @yashy_slice_sort_i64(ptr)\n");
        out.push_str("declare i64 @yashy_slice_index_of_i64(ptr, i64)\n");
        out.push_str("declare i64 @yashy_slice_index_of_f64(ptr, double)\n");
        out.push_str("declare i64 @yashy_slice_index_of_bool(ptr, i64)\n");
        out.push_str("declare i64 @yashy_slice_index_of_string(ptr, i8*)\n");
        out.push_str("declare void @yashy_slice_extend(ptr, ptr, i64)\n");
        out.push_str("declare void @yashy_slice_extend_strings(ptr, ptr)\n");
        out.push_str("declare void @yashy_slice_slice(ptr, ptr, i64, i64, i64)\n");
        out.push_str("declare void @yashy_slice_slice_strings(ptr, ptr, i64, i64)\n");
        out.push_str("declare void @yashy_slice_free(ptr)\n");
        out.push_str("declare void @yashy_slice_free_strings(ptr)\n");
        // The map half of ledger L1's M6 block. An unused `declare` is legal
        // IR, so these are always present for the same reason as the slices.
        out.push_str("declare i8* @yashy_map_new(i64, i64, i64, i64)\n");
        out.push_str("declare void @yashy_map_free(i8*)\n");
        out.push_str("declare void @yashy_map_insert(i8*, ptr, ptr)\n");
        out.push_str("declare i64 @yashy_map_get(i8*, ptr, ptr)\n");
        out.push_str("declare i64 @yashy_map_remove(i8*, ptr, ptr)\n");
        out.push_str("declare i64 @yashy_map_len(i8*)\n");
        out.push_str("declare i64 @yashy_map_contains_key(i8*, ptr)\n");
        out.push_str("declare void @yashy_map_keys(ptr, i8*)\n");
        out.push_str("declare void @yashy_map_values(ptr, i8*)\n");
        // Threads, mutexes and channels (M7). The entry is a function pointer,
        // so the spawn call hands the runtime its synthesized entry directly;
        // the argument block is a byte copy whose size the caller computes from
        // the struct's own layout.
        out.push_str("declare i32 @yashy_thread_spawn(i8*, i8*, i64)\n");
        out.push_str("declare i32 @yashy_thread_join(i32)\n");
        // A fault boundary: the thunk runs the guarded call, and the runtime
        // answers 0 when it returned and 1 when a fault resumed at the frame
        // (see `guard` in the codegen and the runtime's fault-boundary
        // section).
        out.push_str("declare i32 @yashy_fault_run(i8*, i8*)\n");
        out.push_str("declare i8* @yashy_mutex_new()\n");
        out.push_str("declare void @yashy_mutex_lock(i8*)\n");
        out.push_str("declare void @yashy_mutex_unlock(i8*)\n");
        out.push_str("declare void @yashy_mutex_free(i8*)\n");
        out.push_str("declare i8* @yashy_chan_new(i64)\n");
        out.push_str("declare i8 @yashy_chan_send(i8*, i8*, i64)\n");
        out.push_str("declare i8 @yashy_chan_recv(i8*, i8*, i64)\n");
        out.push_str("declare i8 @yashy_chan_try_recv(i8*, i8*, i64)\n");
        out.push_str("declare void @yashy_chan_close(i8*)\n");
        out.push_str("declare void @yashy_chan_free(i8*)\n");
        // The executor (Phase 10, Task 4). An unused `declare` is legal IR,
        // so these are always present like every other runtime family.
        out.push_str("declare i8* @yashy_executor_default()\n");
        out.push_str("declare i32 @yashy_task_spawn(i8*, i8*, i8*)\n");
        out.push_str("declare i32 @yashy_task_poll(i8*, i8*, i8*)\n");
        out.push_str("declare i32 @yashy_block_on(i8*, i8*, i8*)\n");
        out.push_str("declare void @yashy_task_cancel(i8*, i8*, i8*)\n");
        out.push_str("declare void @yashy_task_drop(i8*)\n");
        // Hands a finished child frame back: the owning scope's join frees a
        // spawned task's frame, this call frees a directly called one.
        out.push_str("declare void @yashy_task_release(i8*, i8*)\n");
        // Structured concurrency (Phase 10, Task 5): the scope registry.
        out.push_str("declare i8* @yashy_scope_create(i8*)\n");
        out.push_str("declare void @yashy_scope_join_or_cancel(i8*)\n");
        out.push_str("declare void @yashy_scope_free(i8*)\n");
        // The string half of ledger L1. All of it is declared up front so a
        // later task that starts emitting one of these does not change every
        // golden file a second time; an unused `declare` is legal IR.
        out.push_str("declare i64 @yashy_str_len(i8*)\n");
        out.push_str("declare i8 @yashy_str_byte_at(i8*, i64)\n");
        out.push_str("declare i8* @yashy_str_concat(i8*, i8*)\n");
        out.push_str("declare i8* @yashy_str_append(i8*, i8*)\n");
        out.push_str("declare i8* @yashy_str_from_i64(i64)\n");
        out.push_str("declare i8* @yashy_str_from_f64(double)\n");
        out.push_str("declare i8* @yashy_str_from_bool(i64)\n");
        // The char conversions. `char` is one byte, so both take or return an
        // `i8`; the range check in `yashy_char_from_int` is what makes an `int`
        // into a character.
        out.push_str("declare i8* @yashy_str_from_char(i8)\n");
        out.push_str("declare i8 @yashy_char_from_int(i64)\n");
        // The quoted form of a char, for `${c:?}`.
        out.push_str("declare i8* @yashy_str_debug_char(i8)\n");
        // The `${value:?}` quoted form of a string (M15 Task 20). Declared up
        // front like the rest of the string set.
        out.push_str("declare i8* @yashy_str_debug(i8*)\n");
        out.push_str("declare i1 @yashy_str_eq(i8*, i8*)\n");
        // The content hash behind `hash_value` and the runtime map's string
        // keys. Declared up front like the rest of the string set.
        out.push_str("declare i64 @yashy_str_hash(ptr)\n");
        out.push_str("declare i64 @yashy_str_grapheme_count(i8*)\n");
        out.push_str("declare i8* @yashy_str_grapheme_at(i8*, i64)\n");
        out.push_str("declare i8* @yashy_str_grapheme_slice(i8*, i64, i64)\n");
        out.push_str("declare i8* @yashy_str_nfc(i8*)\n");
        out.push_str("declare i8* @yashy_str_nfd(i8*)\n");
        out.push_str("declare i8* @yashy_str_nfkc(i8*)\n");
        out.push_str("declare i8* @yashy_str_nfkd(i8*)\n");
        out.push_str("declare i8* @yashy_str_case_fold(i8*)\n");
        out.push_str("declare i64 @yashy_str_display_width(i8*)\n");
        out.push_str("declare i64 @yashy_zone_offset(i8*, i64, ptr)\n");
        out.push_str("declare i64 @yashy_rc_new(i64, i64)\n");
        out.push_str("declare i64 @yashy_rc_clone(i64)\n");
        out.push_str("declare void @yashy_rc_release(i64)\n");
        out.push_str("declare i64 @yashy_rc_get(i64, ptr)\n");
        out.push_str("declare i64 @yashy_rc_strong(i64)\n");
        out.push_str("declare i64 @yashy_rc_weak(i64)\n");
        out.push_str("declare i64 @yashy_weak_new(i64)\n");
        out.push_str("declare i64 @yashy_weak_upgrade(i64, ptr)\n");
        out.push_str("declare void @yashy_weak_release(i64)\n");
        out.push_str("declare i8* @yashy_str_from_f64_prec(double, i64)\n");
        out.push_str("declare i8* @yashy_str_pad(i8*, i64, i64, i8*)\n");
        out.push_str("declare i64 @yashy_f64_round_to(double, i64)\n");
        out.push_str("declare i64 @yashy_str_get(i8*, i64, ptr)\n");
        out.push_str("declare i64 @yashy_str_index_of(i8*, i8*)\n");
        out.push_str("declare i1 @yashy_str_contains(i8*, i8*)\n");
        out.push_str("declare i1 @yashy_str_starts_with(i8*, i8*)\n");
        out.push_str("declare i1 @yashy_str_ends_with(i8*, i8*)\n");
        out.push_str("declare i8* @yashy_str_trim(i8*)\n");
        out.push_str("declare i8* @yashy_str_trim_start(i8*)\n");
        out.push_str("declare i8* @yashy_str_trim_end(i8*)\n");
        out.push_str("declare i8* @yashy_str_to_upper(i8*)\n");
        out.push_str("declare i8* @yashy_str_to_lower(i8*)\n");
        out.push_str("declare i8* @yashy_str_replace(i8*, i8*, i8*)\n");
        out.push_str("declare i8* @yashy_str_repeat(i8*, i64)\n");
        out.push_str("declare void @yashy_str_split(ptr, i8*, i8*)\n");
        out.push_str("declare void @yashy_str_lines(ptr, i8*)\n");
        // Reference counting (M3 Task 5). `retain` is declared with the rest so
        // the pairing's second half does not rewrite every golden file; the
        // release half is emitted wherever an owned temporary is consumed.
        out.push_str("declare i8* @yashy_str_retain(i8*)\n");
        out.push_str("declare void @yashy_str_release(i8*)\n");
        // The atomic pair (M7 Task 4). Separate symbols rather than one
        // function with a flag: a program with no thread keeps the plain path,
        // which the spec promises stays free of locks.
        out.push_str("declare i8* @yashy_str_retain_atomic(i8*)\n");
        out.push_str("declare void @yashy_str_release_atomic(i8*)\n");
        // A by-value string lives in an entry-block slot. `_release_value`
        // drops the byte buffer but never frees that caller-owned header.
        out.push_str("declare void @yashy_str_release_value(i8*)\n");
        out.push_str("declare void @yashy_str_release_value_atomic(i8*)\n");
        // Constructors that write a short string straight into the value's
        // slot; the pointer forms above stay for the C and FFI boundary.
        out.push_str("declare i8* @yashy_str_box(ptr)\n");
        out.push_str("declare void @yashy_str_take(i8*, ptr)\n");
        out.push_str("declare void @yashy_str_from_i64_into(ptr, i64)\n");
        out.push_str("declare void @yashy_str_from_bool_into(ptr, i64)\n");
        out.push_str("declare void @yashy_str_from_char_into(ptr, i8)\n");
        out.push_str("declare void @yashy_str_concat_into(ptr, i8*, i8*)\n");
        out.push_str("declare void @yashy_str_append_into(ptr, i8*, i8*)\n");
        out.push_str("declare void @yashy_str_slice_into(ptr, i8*, i64, i64)\n");
        out.push_str("declare void @yashy_str_from_f64_into(ptr, double)\n");
        out.push_str("declare void @yashy_str_from_f64_prec_into(ptr, double, i64)\n");
        out.push_str("declare void @yashy_str_nfc_into(ptr, i8*)\n");
        out.push_str("declare void @yashy_str_nfd_into(ptr, i8*)\n");
        out.push_str("declare void @yashy_str_nfkc_into(ptr, i8*)\n");
        out.push_str("declare void @yashy_str_nfkd_into(ptr, i8*)\n");
        out.push_str("declare void @yashy_str_case_fold_into(ptr, i8*)\n");
        out.push_str("declare void @yashy_str_to_upper_into(ptr, i8*)\n");
        out.push_str("declare void @yashy_str_to_lower_into(ptr, i8*)\n");
        out.push_str("declare void @yashy_str_trim_into(ptr, i8*)\n");
        out.push_str("declare void @yashy_str_trim_start_into(ptr, i8*)\n");
        out.push_str("declare void @yashy_str_trim_end_into(ptr, i8*)\n");
        out.push_str("declare void @yashy_str_replace_into(ptr, i8*, i8*, i8*)\n");
        out.push_str("declare void @yashy_str_repeat_into(ptr, i8*, i64)\n");
        out.push_str("declare void @yashy_str_pad_into(ptr, i8*, i64, i64, i8*)\n");
        out.push_str("declare void @yashy_str_grapheme_at_into(ptr, i8*, i64)\n");
        out.push_str("declare void @yashy_str_grapheme_slice_into(ptr, i8*, i64, i64)\n");
        out.push_str("declare void @yashy_str_debug_into(ptr, i8*)\n");
        out.push_str("declare void @yashy_str_debug_char_into(ptr, i8)\n");
        out.push_str("declare i64 @yashy_str_header_allocations_now()\n");
        // The closure environment (M13 Task 9): a reference-counted block
        // holding the values a closure captured.
        out.push_str("declare i8* @yashy_env_new(i64, i64, i64)\n");
        out.push_str("declare i8* @yashy_env_retain(i8*)\n");
        out.push_str("declare void @yashy_env_release(i8*)\n");
        // The C boundary (spec §8.1, M5 Task 3). `cstr` allocates a copy for a
        // safe call; `ptr` lends the string's own bytes to an `unsafe` one.
        out.push_str("declare i8* @yashy_str_cstr(i8*)\n");
        out.push_str("declare i8* @yashy_str_ptr(i8*)\n");
        // The substring builtin (M6 Task 10). Declared with the string set: the
        // stdlib's `trim` and `split` are written on top of it.
        out.push_str("declare i8* @yashy_str_slice(i8*, i64, i64)\n");
        // Input (ledger L1's input additions, honest signatures in phase 3b).
        // Declared up front for the same reason as the string set. `read_line`
        // answers NULL at end of input, and `parse_i64`/`parse_f64` answer 1
        // and write the number through `out`, or 0 when the text is not one.
        out.push_str("declare i8* @yashy_read_line()\n");
        out.push_str("declare void @yashy_log_event(i8*, i8*)\n");
        out.push_str("declare void @yashy_metrics(i8*, i8*, i64)\n");
        out.push_str("declare i64 @yashy_parse_i64(i8*, ptr)\n");
        out.push_str("declare i64 @yashy_parse_f64(i8*, ptr)\n");
        // Files and the environment (M6 Task 10). `read_file`/`getenv`/`getcwd`
        // report failure as an `io.Error` variant index plus one, so `0` is the
        // only success code; `write_file` uses the same tag and is handed the
        // text's pointer and length separately because a file body may contain
        // a NUL.
        out.push_str("declare i64 @yashy_read_file(i8*, ptr)\n");
        out.push_str("declare i64 @yashy_write_file(i8*, i8*, i64)\n");
        out.push_str("declare i32 @yashy_getenv(i8*, ptr)\n");
        // Byte buffers (phase 3b Task 6). `yashy_alloc_bytes` is `yashy_alloc`
        // with alignment 1 and a byte count; `yashy_read_bytes`/`yashy_write_bytes`
        // report failure as an `io.Error` variant index plus one, so `0` is the
        // only success code.
        out.push_str("declare i8* @yashy_alloc_bytes(i64)\n");
        out.push_str("declare i64 @yashy_read_bytes(i8*, ptr)\n");
        out.push_str("declare i64 @yashy_write_bytes(i8*, i8*, i64)\n");
        out.push_str("declare i64 @yashy_slice_index_of_char(ptr, i64)\n");
        // Program arguments, the working directory, and the clock (R1 slice 2).
        // `args_init` is called once at the entry point; `args_slice` fills a
        // fresh `[]string` of owned strings. Declared up front like the rest,
        // so a program that does not use them still produces the same set.
        // The entry point's one setup call: stdout leaves text mode before the
        // program's first statement, so a C write and a Yashy `print` agree.
        out.push_str("declare void @yashy_runtime_init()\n");
        out.push_str("declare void @yashy_args_init(i32, i8**)\n");
        out.push_str("declare void @yashy_args_slice(ptr)\n");
        out.push_str("declare i64 @yashy_getcwd(ptr)\n");
        out.push_str("declare i64 @yashy_now_ms()\n");
        out.push_str("declare void @yashy_sleep_ms(i64)\n");
        // The diagnostic path (M4). Declared up front like the rest, so a
        // program that starts panicking does not change every golden file
        // again; an unused `declare` is legal IR.
        out.push_str("declare void @yashy_panic(i8*, i8*, i64, i64)\n");
        // The checked-arithmetic path (M4 Task 11). The three intrinsics are
        // LLVM's own non-trapping overflow tests: each computes the result *and*
        // says whether it overflowed in one instruction, which is what keeps a
        // checked `a + b` to one `add`, two `extractvalue`s and a branch. The
        // hand-rolled version of this -- comparing sign bits, or widening to
        // `i128` for the multiply -- is more instructions and one wrong
        // predicate away from being a wrong answer.
        //
        // Whether a program needs any of them is not known until its body is
        // lowered, and they are declared here with the rest for the same reason
        // as every other declare: an unused declaration is legal IR, and
        // emitting one conditionally would make every golden file depend on the
        // program rather than on the compiler.
        out.push_str("declare { i64, i1 } @llvm.sadd.with.overflow.i64(i64, i64)\n");
        out.push_str("declare { i64, i1 } @llvm.ssub.with.overflow.i64(i64, i64)\n");
        out.push_str("declare { i64, i1 } @llvm.smul.with.overflow.i64(i64, i64)\n");
        // The saturating family (`saturating_*`), which clamps instead of
        // reporting anything. `smul.sat` is deliberately absent: it is not
        // implemented in LLVM, so `faults.rs` saturates the multiply by hand from
        // the overflow flag.
        out.push_str("declare i64 @llvm.sadd.sat.i64(i64, i64)\n");
        out.push_str("declare i64 @llvm.ssub.sat.i64(i64, i64)\n");
        // The two ways integer arithmetic stops a program, with the operands, so
        // the message can say which numbers and which operator. The operator is
        // a symbol (`+`, `-`, `*`, `/`, `%`); the runtime owns the wording around
        // it, the way `yashy_panic` owns `panic:`.
        out.push_str("declare void @yashy_panic_overflow(i8*, i64, i64, i8*, i64, i64)\n");
        out.push_str("declare void @yashy_panic_division(i8*, i64, i64, i8*, i64, i64)\n");
        // The third: a shift count outside the shifted type's range. The type's
        // spelling and width are passed so the message can name both.
        out.push_str("declare void @yashy_panic_shift(i8*, i64, i64, i8*, i64, i64)\n");
        // `os.exit(code)` (spec 6.3). Declared up front like everything else, so
        // a program that exits early does not rewrite every golden file; an
        // unused `declare` is legal IR.
        out.push_str("declare void @yashy_exit(i64)\n");
        out.push_str("declare void @yashy_capability_init(i8*)\n");
        for (bytes, name) in self
            .strings
            .iter()
            .chain(self.uninterned.iter().map(|(bytes, name)| (bytes, name)))
        {
            let data_name = format!("{name}.data");
            out.push_str(&format!("{data_name} = {}\n", Self::data_body(bytes)));
            out.push_str(&format!(
                "{name} = {}\n",
                Self::struct_body(bytes, &data_name)
            ));
        }
        for line in &self.lines {
            out.push_str(line);
            out.push('\n');
        }
        out
    }
}

impl Default for Module {
    fn default() -> Self {
        Self::new()
    }
}

/// The `target triple` this compiler emits IR for and drives LLVM with.
///
/// It follows the **Rust toolchain's** environment, not the OS: a
/// `x86_64-pc-windows-gnu` build must not claim `x86_64-pc-windows-msvc`,
/// because the two need different CRTs and `clang` would link the wrong one —
/// or, on a machine with no Visual Studio at all, fail to link at all.
///
/// Every *other* host is not Linux. Before the macOS job existed this function
/// answered `x86_64-unknown-linux-gnu` for anything that was not Windows, so a
/// macOS build asked `/usr/bin/clang` for a Linux target and died on the first
/// system header. The architecture matters for the same reason: an Apple
/// silicon host is `aarch64-apple-darwin`, not the Intel triple.
///
/// The driver reads this same function so the triple baked into the IR and the
/// `--target` it passes to `clang` can never disagree.
pub fn host_target_triple() -> &'static str {
    host_triple(
        std::env::consts::OS,
        std::env::consts::ARCH,
        if cfg!(target_env = "msvc") {
            "msvc"
        } else {
            "gnu"
        },
    )
}

/// The triple for one `(os, arch, env)` combination.
///
/// Split out so a host this build is not running on can still be pinned by a
/// test: the macOS answer is exactly the one no Windows or Linux machine would
/// otherwise exercise.
fn host_triple(os: &str, arch: &str, env: &str) -> &'static str {
    let apple_silicon = matches!(arch, "aarch64" | "arm64");
    match os {
        "windows" if env == "msvc" && apple_silicon => "aarch64-pc-windows-msvc",
        "windows" if env == "msvc" => "x86_64-pc-windows-msvc",
        // The GNU environment has no aarch64 release in the supported set, so
        // it keeps claiming the x86-64 triple every Windows GNU build uses.
        "windows" => "x86_64-pc-windows-gnu",
        "macos" if apple_silicon => "aarch64-apple-darwin",
        "macos" => "x86_64-apple-darwin",
        _ if apple_silicon => "aarch64-unknown-linux-gnu",
        _ => "x86_64-unknown-linux-gnu",
    }
}

#[cfg(test)]
mod host_triple_tests {
    use super::host_triple;

    #[test]
    fn every_host_gets_its_own_triple() {
        assert_eq!(
            host_triple("windows", "x86_64", "msvc"),
            "x86_64-pc-windows-msvc"
        );
        assert_eq!(
            host_triple("windows", "aarch64", "msvc"),
            "aarch64-pc-windows-msvc"
        );
        assert_eq!(
            host_triple("windows", "x86_64", "gnu"),
            "x86_64-pc-windows-gnu"
        );
        assert_eq!(
            host_triple("macos", "aarch64", "gnu"),
            "aarch64-apple-darwin"
        );
        assert_eq!(host_triple("macos", "x86_64", "gnu"), "x86_64-apple-darwin");
        assert_eq!(
            host_triple("linux", "x86_64", "gnu"),
            "x86_64-unknown-linux-gnu"
        );
        assert_eq!(
            host_triple("linux", "aarch64", "gnu"),
            "aarch64-unknown-linux-gnu"
        );
    }
}

/// The `target datalayout` for a triple.
///
/// Three things in a layout differ between the six triples the compiler
/// supports: the mangling character (`m:w` for COFF, `m:e` for ELF, `m:o` for
/// Mach-O), and the pointer/alignment widths an `aarch64` target uses
/// (`i8:8:32-i16:16:32-i64:64-i128:128-n32:64` where `x86_64` has
/// `i64:64-f80:128-n8:16:32:64`). A layout line that disagrees with the triple
/// is not refused by `clang`; it silently changes what a load is assumed to be
/// aligned to, which is exactly the kind of thing that works until it does not.
pub fn data_layout(triple: &str) -> &'static str {
    let aarch64 = triple.starts_with("aarch64");
    if triple.contains("windows") {
        if aarch64 {
            "e-m:w-p270:32:32-p271:32:32-p272:64:64-i8:8:32-i16:16:32-i64:64-i128:128-n32:64-S128"
        } else {
            "e-m:w-p270:32:32-p271:32:32-p272:64:64-i64:64-f80:128-n8:16:32:64-S128"
        }
    } else if triple.contains("apple") {
        if aarch64 {
            "e-m:o-i64:64-i128:128-n32:64-S128"
        } else {
            "e-m:o-p270:32:32-p271:32:32-p272:64:64-i64:64-f80:128-n8:16:32:64-S128"
        }
    } else if aarch64 {
        "e-m:e-i8:8:32-i16:16:32-i64:64-i128:128-n32:64-S128"
    } else {
        "e-m:e-p270:32:32-p271:32:32-p272:64:64-i64:64-f80:128-n8:16:32:64-S128"
    }
}
