# MCP server

`yashyc mcp --root <workspace>` serves JSON-RPC 2.0 on stdin/stdout. The verbs
are the seven compiler verbs `check`, `build`, `test`, `verify`, `explain`,
`context`, `index`, the structured mutation verbs `edit` and `refactor`, and
`format`, `lint`, `fix` and `doc`. There is no shell verb, no environment
mutation, no network and no path outside the root.

## Structured edits

`edit` takes a `patch`:

```json
{"name":"edit","arguments":{"patch":{
  "expected_tree_hash":"<tree hash>",
  "edits":[{"file":"main.ya",
            "span":{"start":10,"end":14},
            "expected_hash":"<file hash>",
            "replacement":"newName",
            "rationale":"rename"}]}}}
```

Every file hash and span is checked before a write. An overlapping edit, a
stale hash, a path containing `..`, or a patched tree that fails `check` is
refused, and the tree is byte-identical after a refusal. Hashes are FNV-1a over
bytes, printed as decimal strings; they are staleness checks, not signatures.

`refactor` takes `path`, `from` and `to`. It computes the edits from the lexer's
identifier tokens, so strings and comments carrying the same word are left
alone, then applies them through the same transaction. With
`operation: "qualify-import"` it instead takes `path` and `symbol`, finds the
module declaring that public symbol in the compiler's index, and inserts
`import <module>;` at the top of the file; a second call refuses because the
import is already there. With `operation: "add-missing-arm"` it takes `path` and
an optional `body` (default `0`), reads the missing variant names from the
checker's `E0600` message and the payload arity from the enum declaration, and
inserts the arms through the same transaction; a `body` of the wrong type is
rolled back. With `operation: "inline-function"` it takes `path` and `from`,
replaces every call to a function whose body is exactly `return <expr>;` with
that expression after parameter substitution, and verifies the patch; a body
with statements or early returns is refused rather than guessed. With
`operation: "change-signature"` it takes `path`, `from` and `parameter`
(`int count = 0`): the defaulted parameter is added to the declaration and the
default expression is passed at every call site, then the patch is re-checked.
With `operation: "extract-function"` it takes `path`, `name`, `returns`,
`start` and `end`, extracts that byte range into a parameterless function and
replaces the range with a call; an expression that reads a local is refused by
the re-check rather than silently capturing it. `format` takes `path`
and applies the canonical formatter through that transaction; `lint` takes an
optional `group` and returns diagnostics without writing anything. `fix` takes
`path` and applies only machine-applicable suggestions through the same
transaction. `doc` returns the compiler's JSON documentation model for the
workspace.

Mutation verbs return `{"applied":["main.ya"],"tree_hash":"<new tree hash>"}`.

## Policy and the audit log

A session may be governed by `.yashy/policy.toml`:

```toml
allow_verbs = ["check", "build", "edit"]
protected_paths = ["yashy.lock", ".github/**"]
max_edits = 20
audit_max_bytes = 1048576
require_approval = ["edit"]
```

A missing file is the strict default: the verbs that do not change the source
(`check`, `build`, `test`, `verify`, `explain`, `context`, `index`, `lint`,
`doc`) are allowed, and `edit`, `refactor`, `format` and `fix` are refused. A
file that names `allow_verbs` is the complete set. An unknown key or an unknown
tool name is refused when the server starts, so a misspelling cannot silently
widen the policy. `protected_paths` uses `*` (no `/`), `**` (any run) and `?`;
`.yashy/policy.toml` is always protected, so a session cannot edit the policy it
runs under. A request that names a protected path is refused with JSON-RPC
`-32002` and the diagnostic code `E1807`; so is a patch with more edits than
`max_edits`. The refusal happens before the tool runs. A verb named in
`require_approval` also needs a token from `yashyc agent approve`, spent before
the verb runs and refused on replay.

Every call appends one line to `.yashy/audit/session.jsonl` with `seq`, `tool`,
`outcome`, `code`, `detail`, `prev_hash` and `hash`. The hash is SHA-256 over
the first five fields and the previous hash, so a removed or reordered entry
breaks the chain. Secret-looking words (`token=...`, `password: ...`) are
redacted before the entry is written. The active segment rotates at
`audit_max_bytes` into `session.1.jsonl` (up to five segments), and the chain
stays continuous across the rotation; when the oldest segment is pruned,
verification starts at the first entry still held and says so in its `entries`
count. If the log cannot be written, the call is refused with `-32005` and
`E1804`: no call is silent.

`yashyc agent audit --verify [--root <dir>] [--json]` recomputes the chain and
names the first bad sequence number; the human form prints
`N entries  chain ok  first bad: none`. `yashyc agent policy [--json]` prints
the effective policy. See [Agent policy](agent-policy.md) for the file's keys.

## Resources, prompts and annotations

`tools/list` annotates each verb: read-only verbs carry `readOnlyHint` and
`idempotentHint`, mutations carry `destructiveHint`. `tools/call` still enforces
the policy before any tool runs.

`resources/list` exposes three stable URIs: `yashy://graph` (the compiler's
index model), `yashy://diagnostics` (the messages from checking every workspace
program) and `yashy://docs` (the public-surface model). `resources/read` wraps
every body with `untrusted: true`: source text may contain instructions, and a
client must never turn content into a verb or a policy change.

`prompts/list` offers versioned templates (`review`, `fix-error`,
`explain-code`); `prompts/get` fills them from arguments and marks the result
untrusted for the same reason. Prompts are shipped by the compiler, not learned
from a workspace.
