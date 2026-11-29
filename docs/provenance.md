# Build provenance

## Edit provenance

Every patch applied through `yashyc edit`/`yashyc refactor`/`yashyc fix` (and
their MCP equivalents) is appended to `.yashy/provenance.jsonl`, one compact
JSON object per patch. The write happens inside the patch transaction, so a
patch that fails its re-check is rolled back and leaves no entry.

Each record carries the session that made it (`YASHY_SESSION_ID`, or
`OPENCODE_SESSION_ID` when the shell exports one; `null` for a human), the
tree hash the patch was computed from, the number of edits, and one entry per
edit with its file, byte span, the SHA-256 of the replaced text, the SHA-256 of
the replacement, and the caller's rationale. `yashyc trace --edits` renders the
log as text; `--json` returns the parsed records.

`yashyc annotate [root] [--json]` turns the same log into a commit message
footer: the number of patches, every session that contributed one (including an
explicit `none (human edit)`), and every tree hash, each on its own
`Provenance-Session:` / `Provenance-Tree:` line. It names *all* sessions rather
than the most recent one: the append-only log may hold work from several
sessions and picking one would hide attribution. `--json` returns the same
facts as a schema-v1 object. The command only prints; it never calls git, makes
a commit or writes `.git`. A malformed log line is an error naming the line
instead of a row silently dropped from the annotation.

## Artifact attestation

`yashyc attest <artifact> --key-id <id> [--material <file>]...` writes an
in-toto Statement v1 with an SLSA v1 predicate next to the artifact:

```text
demo.tar.gz.attestation.json
demo.tar.gz.attestation.sig
```

The statement names the artifact's SHA-256 as its subject, the compiler version,
target and a build type in the predicate, and every `--material` as a named
digest. The signing seed comes from `YASHY_SIGNING_SEED` (64 hex digits), the
same source `publish --key-id` uses.

```text
YASHY_TRUSTED_KEY=release:<hex> yashyc verify-attestation demo.tar.gz \
  --attestation demo.tar.gz.attestation.json \
  --signature demo.tar.gz.attestation.sig
```

Verification checks the signature against the explicit trust set and the
subject digest against the artifact bytes. A signed claim is not the same as a
rebuild: `verify-attestation` does not yet reconstruct the artifact from the
named materials. The reproducible build gate is the stronger check.
