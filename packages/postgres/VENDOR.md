# Vendored native dependency: libpq headers

`packages/postgres` does not vendor a library: the PostgreSQL client library
is a host dependency, the same way a system OpenSSL or a C compiler is. What
it does pin is the ABI it compiles against — the two public libpq headers.

| Name | Version | Source |
|---|---|---|
| libpq headers | PostgreSQL 19 (libpq 190000) | the installed server's `include/` |

`native/include/libpq-fe.h` and `native/include/postgres_ext.h` are copied
verbatim from the release's `src/interfaces/libpq/libpq-fe.h` and
`src/include/postgres_ext.h`. `NATIVE.lock` holds their concatenated SHA-256
in path order (LF-normalised), recomputed by `--test native_pins`; editing a
header without updating the lock fails the gate.

## The library

`yashy.toml` names the library by stem and the install directory by
environment:

```toml
[native]
include = ["native/include"]
lib-dirs = ["${YASHY_POSTGRES_HOME}/lib"]
libs = ["pq"]
```

`yashyc` expands `${YASHY_POSTGRES_HOME}` at manifest load, so the checkout
never commits one machine's install path. On Windows the directory holds
`libpq.lib` (the import library for `libpq.dll`); the driver finds it and
passes its exact path. At run time `libpq.dll` must be on `PATH` (the test
harness prepends the server's `bin`). On a Linux host with `libpq-dev`
installed, set `YASHY_POSTGRES_HOME=/usr` and the driver finds
`/usr/lib/libpq.so`; leaving the variable unset is a manifest error, never a
silent empty search path.

## What is not vendored

The server itself. `--test postgres` starts a throwaway cluster with
`initdb`/`pg_ctl` from the same installation and removes it afterwards; a
host without PostgreSQL skips with a diagnostic, which is the plan's rule for
a fixture a checkout cannot provide.
