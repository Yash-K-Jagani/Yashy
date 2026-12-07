# Vendored native dependency: MariaDB Connector/C headers

`packages/mysql` does not vendor the connector: the client library is a host
dependency, the same way a system OpenSSL or a C compiler is. What it does pin
is the ABI it compiles against — the public Connector/C headers.

| Name | Version | Source |
|---|---|---|
| MariaDB Connector/C headers | 3.4.x (`13.1.2-MariaDB` client) | the installed connector's `include/mysql/` |

Every `.h` under `native/include` is copied verbatim from the connector's
`include/mysql/`. `NATIVE.lock` holds their concatenated SHA-256 in path order
(sorted, LF-normalised), recomputed by `--test native_pins`; editing a header
without updating the lock fails the gate.

## The library

`yashy.toml` names the library by stem and the install directory by
environment:

```toml
[native]
include = ["native/include"]
lib-dirs = ["${YASHY_MARIADB_HOME}/lib"]
libs = ["mariadb"]
```

`yashyc` expands `${YASHY_MARIADB_HOME}` at manifest load, so the checkout
never commits one machine's install path. The driver looks for the first of
`libmariadb.dll.a`, `libmariadb.so`, `libmariadb.lib`, `libmariadb.a` in that
directory. On Windows `libmariadb.lib` is the import library for
`libmariadb.dll`, which lives in the install's `lib/` directory and must be on
`PATH` at run time (the test harness prepends both `lib` and `bin`). On a
Linux host with `libmariadb-dev` installed, set `YASHY_MARIADB_HOME=/usr` and
the driver finds `libmariadb.so`; leaving the variable unset is a manifest
error, never a silent empty search path.

## TLS on Windows

The connector's schannel backend validates the server's certificate chain
against the CA passed to `mysql.connect`, but does not compare the server's
hostname to the certificate. The package asserts the chain (a wrong CA is
refused with `2026`) and does not claim hostname verification; a TLS backend
that checks the name would tighten this, and `docs/gates.md` records the
limitation rather than hiding it.

## What is not vendored

The server. `--test mysql` starts a throwaway server with `mariadb-install-db`
and `mariadbd`, or skips with one diagnostic line when the host has no server,
which is the plan's rule for a fixture a checkout cannot provide.
