# Yashy SDK

`yashy-sdk` is a Rust crate that exposes the compiler's verbs as library calls.
It is a thin adapter over `yashy-driver`: no parser, checker or code generator
lives in the SDK, so a library client and `yashyc` read the same facts from the
same pipeline.

```rust
use std::path::Path;
use yashy_sdk::{check, explain, index, review};

let result = check(Path::new("main.ya"), source, false);
assert!(result.success);
let json = index(Path::new(".")).expect("a workspace index").render();
let entry = explain("E0100").expect("a catalog entry").render();
```

The verbs:

| Call | Same CLI verb |
|---|---|
| `check(path, source, enforce)` | `yashyc check [--json]` |
| `verify(path, source)` | `yashyc verify` — `check` with contracts enforced |
| `build(source, entry, out, options)` | `yashyc build` |
| `index(root)` | `yashyc index --json` |
| `review(root, baseline)` | `yashyc review --json` |
| `impact(root, baseline)` | `yashyc impact --json` |
| `context(root, task, budget)` | `yashyc context --json` (the task-shaped view) |
| `pack(root, request)` | `yashyc context --json --mode <mode>` |
| `explain(code)` | `yashyc explain --json` |
| `trace_edits(root)` | `yashyc trace --edits --json` |
| `annotate(root)` | `yashyc annotate --json` |
| `graph(root)` | `yashyc graph --json` |
| `doc(root, private)` | `yashyc doc --json [--private]` |

Every JSON value uses the CLI's schema-v1 envelope. `CheckResult` carries the
typed diagnostics and a compact client view of them; the CLI's full check
envelope is produced by the driver. `build` takes the driver's `BuildOptions`
verbatim, so flags such as `--release` and `--target` mean the same thing in
both surfaces. `PARITY_VERBS` names the six calls (`explain`, `index`,
`context --mode`, `trace --edits`, `annotate`, `graph` and `doc`) whose JSON is built by the very
same driver function in the SDK and in the CLI; `crates/yashy-sdk/tests/sdk.rs`
compares the two outputs byte-for-value.

`workspace_root(path)` walks up to the nearest `yashy.toml`, which is how a
client finds the workspace a source file belongs to.

The crate is `#![forbid(unsafe_code)]` and is now a re-export of
`yashy_driver::sdk`: there is one implementation of each adapter, in the driver,
so the library crate cannot drift from the command line. The typed-model
accessors (`index_model`, `doc_model`, `graph_from_model`) let the CLI, LSP and
MCP server read the same model through the facade too; `index`, `graph`,
`outline`, `search`, `doc` and `agent docs` now call it. The remaining call sites
use driver functions that have no public facade wrapper yet.
