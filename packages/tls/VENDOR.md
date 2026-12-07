# Vendored native dependency: mbedTLS

One pinned dependency, vendored the way `packages/sqlite` vendors its
amalgamation: exact bytes in the tree, hashed in `NATIVE.lock`, so a source
edit without a lockfile update fails `--test native_pins`.

| Name | Version | Tarball SHA-256 |
|---|---|---|
| mbedTLS | 3.6.8 (LTS) | `bc54b818e87f49c0b3281dd85d24adaede0e63b4e822e3fbd49c005a38b9595b` |

Source: <https://github.com/Mbed-TLS/mbedtls/releases/tag/mbedtls-3.6.8>
(`mbedtls-3.6.8.tar.bz2`, checksum from the release's own
`mbedtls-3.6.8-sha256sum.txt`).

## What is taken

From the release tarball, verbatim (no patches):

- `include/` — the public headers, including `psa/`. Declared to the driver
  by the `[native] include` table in `yashy.toml`.
- `library/` — every `.c` and internal `.h`, compiled as separate
  translation units through the one `link "../native/mbedtls/library/*.c"`
  clause in `src/tls.ya`. (A unity build does not work: the self-test
  statics in several library files share names.)
- `LICENSE` — Apache-2.0, the licence this package is distributed under.

Not taken: `tests/`, `programs/`, `docs/`, `scripts/`, `framework/`,
`3rdparty/` (the default configuration does not use the TF-M ECDH variant),
`visualc/`. The server fixture in `tests/server.c` is this package's own
test code, built by the harness against the same vendored sources.

`native/yashy_tls_shim.c` is also this package's own code: the boundary
between Yashy values and mbedTLS pointers. It is not part of the pin.

## The pin

`NATIVE.lock` holds one row, `mbedtls=3.6.8:<sha256>`, where the hash is
over the vendored files' bytes concatenated in path-sorted order (paths
relative to `packages/tls/`, LF-normalised — the same bytes git stores).
`--test native_pins` recomputes it from disk.
