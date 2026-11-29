# The sandbox

`yashyc run --sandbox` and `yashyc test --sandbox` run a program under a
default-deny capability set. A capability is a named path or a named feature;
absence is denial, so a program that names nothing can read and write nothing.

## The set

| Capability | Flag | Default |
|---|---|---|
| read | `--allow-read <path>` (repeatable) | none |
| write | `--allow-write <path>` (repeatable) | none |
| network | — | off |
| child processes / tasks | — | off |
| wall clock | `--time <ms>` | 5000 |
| memory | `--memory <mb>` | 256 |
| output | `--output-cap <bytes>` | 1 MiB |

Paths are canonicalised once at launch, so the check is a prefix test on real
paths rather than a string test on spellings. The set is handed to the child as
`YASHY_SANDBOX*` variables, so the runtime and the driver read one model and
there is no second channel.

## Who enforces what

- **Filesystem, network, spawn**: the runtime's entry points consult the
  allowlist before opening, connecting or starting a task. A denial is a value
  (`io.Error`) for a fallible call and `E1900` naming the capability otherwise.
- **Time**: the driver polls the child and kills it past `--time`, then reports
  `E1901` with `time (<n> ms)`.
- **Output**: the driver pipes both streams through a bounded reader, keeps the
  first `--output-cap` bytes, and kills the child the moment there is one byte
  more. The prefix is followed by `[sandbox] output truncated at <n> bytes` and
  `E1901` names `output (<n> bytes)`. `run --sandbox --json` is the same facts
  as one envelope, with `limit_breached` naming `time`, `output` or `null`.
- **Syscalls**: on Linux/x86-64 a seccomp filter is installed in the child
  before exec. It refuses tracing, module loading, mount, namespace changes and
  similar kernel interfaces the capability model never grants, with `EPERM`;
  everything else — including the exec of the program itself, `mmap`, `futex`
  and thread clone — is allowed. A kernel that refuses the filter refuses the
  launch; other platforms have no syscall layer and say so through `doctor`.
- **Memory and process count**: Windows creates a Job Object with a job-memory
  limit, an active-process limit of 64 and kill-on-close. Linux and Darwin set
  `RLIMIT_AS`, `RLIMIT_CPU` and `RLIMIT_NPROC` in the child before exec.
  Darwin accepts `RLIMIT_AS` without enforcing it the way Linux does, so the
  portable memory bound is the runtime's own live-allocation cap
  (`YASHY_SANDBOX_MEMORY_MB`), which `alloc_bytes` past the cap trips.

## What is not a sandbox

The sandbox bounds the compiled program's capabilities and resources; it is not
a security boundary against a hostile compiler or a hostile host. A path that
the allowlist names is fully readable and writable, and the driver itself runs
outside the set. The escape corpus
(`crates/yashy-driver/tests/sandbox_escape.rs`) and the limit tests
(`crates/yashy-driver/tests/sandbox_limits.rs`) are the evidence for the rows
above; `docs/gates.md` tracks anything still owed.
