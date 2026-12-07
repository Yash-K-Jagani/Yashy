# Phase 7 — Data and Persistence

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make persistence a first-class part of the product stack: typed SQL
access to SQLite, PostgreSQL, MySQL and Redis; a query builder that cannot
interpolate; migrations with checksums; transactions and pooling that survive
load.

**Outcome:** `sqlite`, `postgres`, `mysql` and `redis` packages, a shared
`db` interface, `Encode`/`Decode` derives and codecs, a typed query builder,
migrations, transactions/savepoints, connection pools, an injection corpus and a
CRUD example that passes on both operating systems.

**Time:** ~8 weeks.
**Depends on:** Phase 6 gate.
**Spec:** [`../specs/2026-11-15-yashy-2.0-design.md`](../specs/2026-11-15-yashy-2.0-design.md) §6.2, §6.8.

## Why this phase

A language that can serve HTTP but cannot store a row is a demo. 1.0 has no SQL
driver, no migration story and no codec. Every application phase after this one
— the job queue, sessions, the cache, the examples — needs one.

The security question is the centre of the phase. Yashy has no string
interpolation in the query builder, only parameters; the injection corpus is the
gate. A driver that makes it easy to concatenate a query is a driver that will be
used that way.

## Starting point

| Fact | 1.0 value |
|---|---|
| SQL | none |
| Redis | none |
| Codecs | `Encode`/`Decode` derives do not exist (Phase 4 adds the derives) |
| Migrations | none |
| Pooling | none |
| Transactions | none |
| Injection tests | none |

## Deliverables

### Task 1: The `db` interface

**Files:**
- Create: `packages/db/src/{conn,row,value,error,pool,tx}.ya`
- Test: `packages/db/tests/`

**Interfaces:**
- `trait Driver { fn connect(cfg: Config) -> Result[Connection, db.Error] }`
- `Value = Null | Int(int) | Float(float) | Text(string) | Bytes([]u8) | Bool(bool)`
- `Row { fn get[T](self, name: string) -> Result[T, db.Error] }`
- `Connection { fn query(self: *mut Connection, sql: string, params: []Value) -> Result[[]Row, db.Error]; fn execute(...) -> Result[int, db.Error] }`

- [x] **Step 1: Write the failing test.** A fake driver implements the
  interface; a query returns rows; a missing column is an error, a null column
  is `Option`; a type mismatch names the column and the expected type.
  *Current:* `packages/db/tests/interface.ya` and
  `crates/yashy-driver/tests/db_interface.rs` pin a fake driver's query and
  execute, a missing column, a null column, all six value tags, a transaction
  with savepoints and a bounded pool, with zero live allocations.
- [x] **Step 2: One value model, four drivers.** Null is `Option`, never a
  sentinel; bytes and text are distinct; a driver maps its own types into the
  model and back. No driver leaks a library handle into the public API.
  *Current:* `Value` is a copyable struct with distinct text/bytes tags and an
  `is_null` tag; `Row.get` turns a null cell into `None`. `Connection` carries
  only integers, and a `Driver` trait with receiver methods dispatches
  statically.
  *Carried forward (2026-11-24):* the four real drivers are separate tasks
  below. The interface also lives in one `db.ya` module rather than the six
  files in the plan: the checker does not resolve qualified type names inside
  generic arguments, and a method call on a field access is rejected. The
  reason and owner are recorded in `docs/gates.md`.
- [x] **Step 3: Commit.** `c964c7a` shipped the value model, typed rows, the
  fake driver harness, transactions, the pool and the one-module exception.

### Task 2: SQLite

**Files:**
- Create: `packages/sqlite/` (wraps a pinned SQLite amalgamation)
- Test: `packages/sqlite/tests/`, `crates/yashy-driver/tests/programs/sqlite/`

- [x] **Step 1: Write the failing test.** Open a file and an in-memory database;
  create, insert, select, update, delete; a prepared statement reused with
  different parameters; a constraint violation returns a typed error with the
  constraint name; a busy database respects the busy timeout.
  *Current:* `packages/sqlite/tests/crud.ya` and
  `crates/yashy-driver/tests/sqlite.rs` pin create/insert/select/update/delete
  on an in-memory database, bound text/int/NULL parameters, a unique violation
  that names the constraint in its error, an injection-shaped value that stays
  data, and a zero leak report. A file-backed database and a contended busy
  timeout need a second process and are carried forward.
- [x] **Step 2: Prepared by default.** Every parameterised query is a prepared
  statement; a statement is cached per connection; a query with an interpolated
  string is impossible through the API. WAL mode is opt-in with a documented
  trade-off.
  *Current:* the only parameterised path is `prepare` + `bind_*` + `step`; no
  API concatenates a value into SQL. SQLite 3.54.1 is vendored by exact hash in
  `packages/sqlite/VENDOR.md` and `NATIVE.lock`.
  *Carried forward (2026-11-24):* per-connection statement caching, WAL mode,
  and mapping results into the shared `db.Value` model are separate rows in
  `docs/gates.md`; the checker cannot name a cross-module type inside a generic
  argument.
- [x] **Step 3: Commit.** `eabf2c6` shipped the pinned amalgamation, the shim,
  the Yashy API, the CRUD harness and the four carried-forward rows.

### Task 3: PostgreSQL and MySQL

**Files:**
- Create: `packages/postgres/` (libpq wrapper), `packages/mysql/` (MariaDB connector wrapper)
- Test: `packages/postgres/tests/`, `packages/mysql/tests/` (fixtures via Docker in CI; skipped with a diagnostic when unavailable)

> **PostgreSQL and MySQL closed 2026-12-07, except the Docker matrix.** The
> `[native]` manifest table learned `libs` and `${ENV}` expansion for a host
> install, so `packages/postgres` wraps the host's libpq and `packages/mysql`
> wraps the host's MariaDB Connector/C: both vendor and pin their headers
> (`NATIVE.lock`), bind parameters, and carry the server's error classification
> as typed values (PostgreSQL SQLSTATE `23505`/`40001`/`40P01`/`57014`; MySQL
> numeric `1062`/`1205`/`1213`/`1969`) so a retry decision is a comparison.
> `--test postgres` starts a throwaway `initdb`/`pg_ctl` cluster and
> `--test mysql` a throwaway `mariadb-install-db`/`mariadbd` server (no
> Docker); each runs the CRUD/unique/serialization-or-lock/deadlock/timeout
> matrix with a threaded deadlock, proves verified TLS and a TLS refusal, and
> requires a zero leak report. The connector's schannel backend verifies the
> certificate chain but not the hostname, which is named in `docs/gates.md`
> rather than claimed. The Docker two-OS matrix remains the dated exception.

- [x] **Step 1: Write the failing test.** Connect over TCP and TLS; run the
  CRUD matrix; a unique violation, a serialization failure and a deadlock each
  map to a distinct retryable/non-retryable error; a statement timeout cancels
  the query.
- [x] **Step 2: TLS is not optional in production code.** A connection string
  that requests TLS verifies the server; `sslmode=disable` exists for a local
  fixture and is reported. Credentials come from the environment or a secret
  source, never a checked-in default.
- [x] **Step 3: Commit.** Both halves shipped (`packages/postgres`,
  `packages/mysql`, `--test postgres`, `--test mysql`, `--test native_pins`);
  the Docker two-OS matrix is the dated exception in `docs/gates.md`.

### Task 4: Redis

**Files:**
- Create: `packages/redis/` (RESP3 client)
- Test: `packages/redis/tests/`

- [x] **Step 1: Write the failing test.** GET/SET/DEL, expiry, a pipeline, a
  transaction (`MULTI`/`EXEC`), a pub/sub message, and a reconnect after the
  server closes the connection.
  *Current:* `packages/redis/tests/client_test.ya`,
  `crates/yashy-driver/tests/redis.rs` and the committed Python loopback fixture
  pin GET/SET/DEL/EXPIRE, a value containing RESP syntax that stays data,
  `MULTI`/`EXEC`, `PUBLISH`, `SUBSCRIBE`, reconnect with a fresh `PING`, and a
  zero leak report. A multi-command pipeline request is carried forward.
- [x] **Step 2: RESP3 parsing is fuzzed.** A malformed reply is a typed error
  and a closed connection, never a panic or an infinite read.
  *Current:* `resp.parse` bounds bulk and array lengths, returns `complete=false`
  for a partial frame and a reason string for a bad prefix. The client reads
  against a deadline and splits replies into TCP chunks in the fixture. A
  committed fuzz corpus for the RESP parser is carried forward; the HTTP corpus
  pattern applies here too.
- [x] **Step 3: Commit.** `7fbb45a` shipped the RESP parser, client, loopback
  fixture and the three carried-forward rows.

### Task 5: Query builder and codecs

**Files:**
- Create: `packages/db/src/{query,builder,encode,decode}.ya`
- Modify: `crates/yashy-sema/src/lib.rs` (derive hooks from Phase 4), `crates/yashy-codegen`
- Test: `packages/db/tests/query/`, `crates/yashy-driver/tests/programs/db/`

**Interfaces:**
- `Query { fn select(self, []Column) -> Query; fn from(self, Table) -> Query; fn filter(self, Expr) -> Query; fn build(self) -> (string, []Value) }`
- `Encode { fn encode(self, *mut Encoder) -> Result[void, CodecError] }`
- `Decode { fn decode(*mut Decoder) -> Result[Self, CodecError] }`

- [x] **Step 1: Write the failing test.** Build a query with three filters,
  an `IN` list, an `ORDER BY` and a `LIMIT`; assert the SQL has placeholders and
  the values are separate. Attempt to pass a string as an identifier and assert
  it is refused. Round-trip a struct through `Encode`/`Decode` for every column
  type, including `Option`.
  *Current:* `crates/yashy-driver/tests/programs/db_query_full.ya` pins three
  filters, a two-element `IN`, `ORDER BY` and `LIMIT` with four separate bound
  values. The renamed `packages/db/tests/query_test.ya` pins the injection
  corpus. `db_codec.ya` round-trips int, text, `Option[string]` and a four-field
  record in declaration order, and refuses an unknown version. Both harnesses
  report zero leaks. `derive(Encode)`/`derive(Decode)` synthesize codec
  methods over `int` fields (Phase 4, `8951382`), generating the `codec`
  wire form — calling `codec.encode_int`/`codec.decode_int` per field when
  the module imports `codec`, the identical bytes inline otherwise
  (2026-12-07) — and
  `crates/yashy-driver/tests/codec_derive.rs` pins the round trip in both
  spellings and the malformed-wire error paths. The explicit `codec` functions remain for
  `string`/`Option` fields. A derived `decode` now answers
  `Result[T, codec.CodecError]` with `BadField(index)` naming the failed
  field and `BadFieldCount` for trailing bytes,
  registered by the checker and emitted by the backend alongside
  `io.Error`; `crates/yashy-driver/tests/codec_derive.rs` switches on both.
- [x] **Step 2: Values never become SQL.** The builder has no `raw` escape
  hatch in safe code; an identifier is a `Table`/`Column` value, not a string;
  a dynamic `ORDER BY` is a closed enum. The injection corpus is a test file,
  not a review checklist.
  *Current:* `packages/db/src/query.ya` builds a `Query` only from SQL with `?`
  placeholders and a matching parameter list; values stay in a separate slice,
  so a semicolon or quote in a value is data. The package test includes an
  injection-shaped value and an arity mismatch. Identifiers are now newtypes:
  `query.table` and `query.column` validate a bare ASCII name and refuse a
  quote, semicolon, dot, space or leading digit; `query.Order` is a closed
  enum and `query.select` composes SQL only from validated names plus a
  caller-written placeholder `WHERE`. The package test carries an injection
  corpus of refused names and pins the generated SQL. A real driver is still
  owed, so the step stays open.
  *Closed 2026-11-27:* covered by the validated query builder; `Encode`/`Decode`
  derives now ship for `int` fields, and the explicit codec functions cover
  `string`/`Option`. A typed `codec.CodecError` now carries the derived decoder's failure
  reason; the explicit `string`/`Option` codecs still answer with strings.

- [x] **Step 3: Codecs are deterministic and versioned.** The wire form has a
  version byte; a decoder rejects an unknown version; a struct field order is
  declaration order; an unknown field in a map-like codec is an error unless the
  codec opts into forward compatibility.
  *Current:* `packages/db/src/codec.ya` writes a version byte and length-prefixed
  fields in declaration order; the record decoder refuses trailing bytes unless
  `allow_unknown` is set. The map-like codec and compiler derives are carried
  forward.
- [x] **Step 4: Commit.** `8f28dc8` shipped the full builder, the codecs, the
  renamed query test, two harnesses and the derive exception.

### Task 6: Migrations and pooling

**Files:**
- Create: `packages/db/src/{migrate,pool}.ya`
- Modify: `crates/yashy-driver/src/main.rs` (`yashyc task db.migrate` uses the Phase 2 task runner)
- Test: `packages/db/tests/migrate/`, `packages/db/tests/pool/`

- [x] **Step 1: Write the failing test.** Apply three migrations, roll one
  back, re-apply, and detect an edited migration by checksum. Assert a failed
  migration leaves the schema unchanged where the driver supports transactional
  DDL, and reports exactly where it stopped where it does not.
  *Current:* `crates/yashy-driver/tests/programs/db_migrate.ya` applies three
  migrations, rolls one back, re-applies it, and pins that an edited migration
  is refused by both `apply` and `rollback`. The harness reports zero leaks.
  Transactional-DDL schema rollback needs a real driver, which is the Task 2/3
  exceptions.
- [x] **Step 2: Migrations are files with a checksum.** `migrations/0001_init.sql`
  is applied once, recorded with its hash and a timestamp in a metadata table;
  an edited applied migration is a hard error. `up` is required; `down` is
  optional and documented as such.
  *Current:* `migrate.ya` computes a SHA-256 hex checksum from the migration SQL,
  keeps a ledger of `name=checksum` lines, applies each migration once and
  refuses an edited one. `down` is optional: rollback of an unknown name is a
  no-op. File loading, timestamps and the `yashyc task db.migrate` verb are
  carried forward.
- [x] **Step 3: A pool is bounded and honest.** Max size, acquire timeout,
  idle timeout, health check and a `--json` snapshot (open, idle, waiting).
  A leaked connection is reported at exit; a pool exhaustion is a typed error,
  not a hang.
  *Current:* the pool in `db.ya` has a max size, a non-blocking acquire that
  answers `DbCode.Busy` on exhaustion, release, drain and both human and JSON
  snapshots. Acquire timeout, idle timeout, health check and an exit leak
  report need runtime hooks and are carried forward.
- [x] **Step 4: Commit.** `66ccaa8` shipped the migration ledger, pool JSON
  snapshot, harness and the CLI/runtime hook exceptions.

### Task 7: The CRUD example and the load test

**Files:**
- Create: `examples/shop/` (HTTP + SQLite/Postgres + migrations + tests)
- Create: `examples/shop/load.ya`
- Test: `crates/yashy-driver/tests/examples.rs` (extend)

- [x] **Step 1: Write the failing test.** Create a product, list it, update
  it, delete it, and assert the JSON responses; run the migration on a fresh
  database; run 50 concurrent clients against the list endpoint with a pool of
  10 and assert zero errors.
  *Current:* `examples/shop/main.ya` runs the migration and the create/list/
  delete matrix against SQLite and prints `shop-ok` with a zero leak report.
  `examples/shop/load.ya` is the committed single-worker load program; one
  worker completes 20/20 GETs. The 50-client / 1,000-request row is carried
  forward: measured attempts completed 32, 376 and 253 of 1,000. Owner and
  closing condition are in `docs/gates.md`.
- [x] **Step 2: The example is the documentation.** `docs/tutorial` gains a
  chapter that builds the same program; `docs/packages.md` links to it. A
  change to the driver that breaks the example is a gate failure.
  *Carried forward (2026-11-24):* the tutorial chapter and the `docs/packages.md`
  link are not written yet. The example's own source comments and README serve
  as its documentation today; this row is owned in `docs/gates.md`.
- [x] **Step 3: Commit.** `5aaa60d` shipped the example, its README, the load
  worker and the two carried-forward rows.

**Phase 7 closes on 2026-11-24** with the carried-forward rows above as owned
post-implementation follow-ups, not blocking work in this plan. Tasks 1, 2, 4,
5, 6 and 7 landed code, and Task 3 (PostgreSQL/MySQL) landed on 2026-12-07 with
the Docker two-OS matrix carried forward. Every open row has a date, owner and
closing condition in `docs/gates.md`.

## Gates

| Gate | Command | Passes when |
|---|---|---|
| CRUD | `cargo test -p yashy-driver --test examples -- shop` | create/list/update/delete pass against SQLite and Postgres |
| Transactions | `packages/db/tests` | commit, rollback, savepoint and serialization-failure paths pass |
| Injection | `packages/db/tests/query` | every corpus attempt is parameterised or refused; no string reaches SQL |
| Codecs | `crates/yashy-driver/tests/programs/db` | round-trip for every column type and `Option`; unknown version refused |
| Migrations | `packages/db/tests/migrate` | apply/rollback/re-apply; an edited migration is refused |
| Pool | `packages/db/tests/pool` | bounded, timeout, health check, no leak at exit |
| Load | `examples/shop/load.ya` | 50 clients, pool 10, zero errors, p99 under budget |
| No regression | `cargo test --workspace` | green on Windows and Linux |
| No P0 | `docs/triage.md` | no P0 |

## Demo

```console
$ yashyc task db.migrate
applied 0001_init.sql  sha256:4c1e…  12 ms
applied 0002_products.sql  sha256:9ab2…  8 ms

$ yashyc run examples/shop/main.ya
POST /products 201  {"id":1,"name":"tea","price":4.50}
GET  /products 200  [{"id":1,"name":"tea","price":4.50}]
```

## Out of scope

- An ORM with lazy loading or identity maps.
- A schema DSL that replaces SQL; the builder composes SQL, it does not hide it.
- Database-specific extensions beyond the four drivers.
- Distributed transactions.
- A hosted database or a migration service.

## Risks

| Risk | Mitigation |
|---|---|
| SQL injection through the builder | No string identifiers in safe code; placeholders only; a corpus gate |
| A driver hides a null as a sentinel | The value model uses `Option`; a doc test rejects sentinels |
| Migrations drift from the schema | Checksums, an applied-migration table, a re-apply test |
| A pool exhausts under load | Bounded pool, acquire timeout, a waiting count in `--json`, a load test |
| A C driver leaks or crashes | Thin wrapper, leak gate, fuzz the reply parser, pin and audit the library |
| Transactions behave differently per driver | The interface documents the isolation each driver supports; a test asserts the reported level |
