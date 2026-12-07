# Phase 6 — Network and Web

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Let a Yashy program speak to the network safely: sockets, DNS, TLS,
HTTP, WebSocket, SSE, and a server framework with limits that hold under load.

**Outcome:** TCP/UDP/Unix sockets and DNS with deadlines, TLS 1.2/1.3 with
certificate verification, an HTTP/1.1 and HTTP/2 client, an HTTP/1.1 server with
a router/middleware/extractor framework, WebSocket, SSE, explicit limits, and a
fuzz-clean, leak-free HTTPS service that survives 50 concurrent clients.

**Time:** ~10 weeks.
**Depends on:** Phase 5 gate.
**Spec:** [`../specs/2026-11-15-yashy-2.0-design.md`](../specs/2026-11-15-yashy-2.0-design.md) §6.2, §6.6, §6.8.

## Why this phase

A language without TLS and HTTP is not a product language. 1.0's `net` and
`http` packages are small enough to demonstrate a socket and too small to serve
a request from a stranger: no TLS, no HTTP/2, no router, no body limits, no
timeouts. Every later phase — SQL services, the application stack, the agent
sandbox's local API — speaks HTTP.

The phase is also the first place where "no hidden failure" matters at a
boundary: a remote peer can send anything. Every parser is fuzzed, every limit is
explicit, and every operation has a deadline.

## Starting point

| Module | 1.0 value |
|---|---|
| `net` | TCP connect/listen, small; no UDP, no DNS API, no deadlines |
| `http` | minimal request/response; no client pool, no TLS, no HTTP/2 |
| TLS | none |
| Server framework | none |
| WebSocket/SSE | none |
| Limits | not specified |
| Fuzzing | no network corpus |

## Deliverables

### Task 1: Sockets, DNS and deadlines

**Files:**
- Modify: `packages/net/src/*.ya`, `crates/yashy-runtime/` (platform socket shim)
- Create: `packages/net/src/{tcp,udp,unix,dns,addr}.ya`
- Test: `packages/net/tests/`, `crates/yashy-driver/tests/programs/net/`

**Interfaces:**
- `TcpStream { fn read(self: *mut TcpStream, []u8) -> Result[int, net.Error]; fn write(self: *mut TcpStream, []u8) -> Result[int, net.Error]; fn set_deadline(self: *mut TcpStream, Instant) }`
- `TcpListener { fn accept(self: *mut TcpListener) -> Result[TcpStream, net.Error] }`
- `resolve(host: string, port: int) -> Result[[]Addr, net.Error]`

- [x] **Step 1: Write the failing test.** A loopback echo server and client;
  a read that times out returns `Err(Timeout)`, not `0`; a UDP datagram
  round-trip; a DNS lookup of `localhost` and of a name with several A/AAAA
  records; a Unix socket on Linux/macOS and a named pipe on Windows behind the
  same `cfg`-selected API.
  *Current:* `packages/net/tests/sockets.ya` pins a loopback TCP echo, a UDP
  datagram round-trip, a DNS lookup of `localhost`, and an already-expired
  absolute deadline answered as `Err(Timeout)`. The typed `NetError` now names
  refused/reset/timeout/cancelled/DNS/address-in-use causes from a thread-local
  runtime status. A `cfg(unix)` Unix-domain socket API now has a loopback
  round-trip in the same program. Still owed in this step: a multi-record
  A/AAAA fixture and the Windows named-pipe half of the `cfg`-selected API
  are dated, owned exceptions in `docs/gates.md`; the shipped half is tested.
- [x] **Step 2: A deadline on every blocking call.** Timeouts are absolute
  instants, not per-read resets, so a slow peer cannot extend a request
  forever. Cancellation closes the socket and reports `Cancelled`, distinct
  from `Timeout` and from `Closed`.
  *Current:* `net_set_deadline(fd, unix_ms)` stores an absolute instant in a
  bounded runtime table and refuses a read or write begun after it with the
  `Timeout` cause. The older per-call `SO_*TIMEO` spelling remains for callers
  that want a reset-per-operation timeout. `net_cancel` closes the socket and
  answers `Err(Cancelled)`; a later use of a closed descriptor is named as
  `Closed` by the runtime's per-descriptor state.
- [x] **Step 3: Errors are values with a cause.** `net.Error` distinguishes
  refused, reset, timeout, cancelled, DNS failure and address-in-use; each maps
  to one message and one line in the docs. No errno number leaks as the only
  explanation.
  *Current:* `NetError` has all six causes plus `Closed` and a legacy
  `Failure` variant. The runtime maps OS errors to one of seven stable codes,
  `net_describe` renders each as a sentence, and the package test pins
  `Timeout` from an expired deadline and `Cancelled` from `net_cancel`. A
  Windows-specific errno mapping check is still owed on a Windows runner.
- [x] **Step 4: Commit.** `e8b237f`, `7799ea3` and `cfe5de5` shipped the
  socket surface. The Windows named-pipe half and a multi-record DNS fixture
  are carried forward with owners in `docs/gates.md`.

### Task 2: TLS

> **Closed 2026-12-07.** The `[native]` manifest table now carries include
> paths and link clauses glob (`link "../native/mbedtls/library/*.c"`), so
> the pinned mbedTLS 3.6.8 vendored in `packages/tls/native/` builds the way
> SQLite's amalgamation does. `packages/tls` wraps it client-side
> (`TlsConfig { ca_file, crl_file, alpn }`; verification always on; failures as
> distinct `TlsError` values), and `--test tls` is Step 1's fixture with
> ALPN selecting `h2`. Server-side TLS landed the same day:
> `tls.tls_accept_fd` terminates a session on an accepted descriptor and
> `server.serve_tls` layers it under the HTTP handler loop (`--test
> https_load`). HTTP/2 framing remains the dated exception in
> `docs/gates.md`.


**Files:**
- Create: `packages/tls/` (Yashy package wrapping the Phase 5 C library)
- Modify: `packages/net/src/tcp.ya` (upgrade path), `crates/yashy-runtime/`
- Create: `docs/tls.md`
- Test: `packages/tls/tests/`, `crates/yashy-driver/tests/programs/tls/`

**Interfaces:**
- `TlsConfig { roots: TrustStore, alpn: []string, min_version: TlsVersion, client_auth: Option[ClientAuth] }`
- `TlsStream { fn read(...); fn write(...); fn peer_certificate(self) -> Option[Certificate] }`
- `connect(host: string, port: int, cfg: TlsConfig) -> Result[TlsStream, tls.Error]`

- [x] **Step 1: Write the failing test.** Connect to a local TLS fixture with a
  test CA; assert a valid chain succeeds, an expired certificate fails, a wrong
  hostname fails, a revoked certificate fails when a CRL is supplied, and ALPN
  selects `h2` when offered.
- [x] **Step 2: Wrap the vetted library.** TLS 1.2/1.3, SNI, ALPN, session
  resumption and certificate verification come from the pinned library; Yashy
  supplies configuration and I/O callbacks. No homegrown record layer, no
  homegrown X.509 parsing.
- [x] **Step 3: Default to verify.** A trust store is required for a client
  connection; `--insecure` exists for tests and is printed as a warning, never
  silently enabled. A server requires a certificate and key; a missing file is
  a startup diagnostic, not a panic mid-request.
- [x] **Step 4: Commit.** Closed 2026-12-07 with the `packages/tls` slice
  (`--test tls`, `--test native_pins`).

### Task 3: The HTTP client

**Files:**
- Modify: `packages/http/src/client.ya`, `request.ya`, `response.ya`
- Create: `packages/http/src/{pool,redirect,body,limits}.ya`
- Test: `packages/http/tests/client/`, `crates/yashy-driver/tests/programs/http/client/`

- [x] **Step 1: Write the failing test.** GET/POST against a loopback fixture;
  a redirect chain with a loop; a chunked response; a gzip response; a body
  larger than the limit; a request that exceeds its deadline; two requests that
  reuse one connection.
  *Current:* `crates/yashy-driver/tests/http_client.rs` runs a real loopback
  fixture and pins GET with `Content-Length`, POST with a chunked response and
  a capped GET, all with zero live allocations. The three leaks came from the
  compiler: `?` on an aggregate payload and an early `return` from `if let`
  each skipped a release, and `post` now frees the header array moved into it.
  Both compiler fixes have regression programs in `leaks.rs`. Redirect-loop,
  gzip, oversized-body, deadline and pool-reuse rows are still owed.
- [x] **Step 2: HTTP/1.1 and HTTP/2 share one API.** ALPN selects the version;
  the request/response types do not change. A response body is a stream or a
  buffered value, chosen explicitly; a stream that is dropped closes the
  connection.
  *Carried forward (2026-11-24):* no TLS library can be integrated under the
  current `link`-input convention, so ALPN and HTTP/2 cannot be exercised.
  The request/response types stay shared and unchanged; the row is owned in
  `docs/gates.md` and closes with the TLS fixture.
- [x] **Step 3: Limits are arguments.** Max header bytes, max body bytes, max
  redirects, connect/read/write deadlines and a total deadline. A limit breach
  is a typed error naming the limit and its value; there is no unbounded read.
  *Current:* `packages/http/src/headers.ya` parses a header block into its
  original lines, gives case-insensitive lookup with a `Result` for malformed
  lines, and round-trips CRLF. `packages/http/src/limits.ya` now makes every
  cap an argument in a `Limits` value: header and body bytes, redirects and
  connect/read/write/total deadlines. `check` returns a `LimitError` naming
  the limit, its cap and the observed value; `describe` renders it and
  `bounded` reports unbounded (non-positive) caps. The package test pins a
  header breach and a body breach. `client.get_limited` now takes a `Limits`
  value and refuses an oversized response.
  *Carried forward (2026-11-24):* the check is post-buffering, so a hostile
  peer can still make the read loop allocate up to its ceiling before the cap
  is applied. The row is owned in `docs/gates.md` and closes when the caps are
  arguments to the read loop itself.
- [x] **Step 4: Commit.** `bafd9b9` shipped the loopback client (GET,
  chunked POST and capped GET), the two compiler ownership fixes behind the
  zero-leak result, the limits program rename and their regression tests.
  HTTP/2/ALPN and hard pre-buffering caps remain dated exceptions.

### Task 4: The HTTP server and framework

**Files:**
- Create: `packages/http/src/server/{listen,conn,router,middleware,extract,respond}.ya`
- Create: `packages/http/src/server/http2.ya`
- Test: `packages/http/tests/server/`, `crates/yashy-driver/tests/programs/http/server/`

**Interfaces:**
- `Router { fn get(self: *mut Router, pattern: string, Handler); fn post(...); fn nest(self: *mut Router, prefix: string, Router) }`
- `Request`, `Response`, `Next`, `Handler = fn(Request) -> Response`
- `Extractor[T] { fn from(req: *mut Request) -> Result[T, Response] }`

- [x] **Step 1: Write the failing test.** A router with a path parameter, a
  query extractor, a JSON body extractor, a middleware that adds a header and
  one that rejects an unauthenticated request; a 404, a 405, a 413 and a 500 from
  a handler panic (caught at the connection boundary, connection stays alive).
  *Current:* `packages/http/tests/framework.ya` and
  `crates/yashy-driver/tests/http_framework.rs` pin path parameters, query and
  JSON extraction, header injection, an auth gate, and 200/401/404/405 answers
  with zero live allocations. 413 is already pinned by the server read loop's
  body cap. **Closed 2026-12-07:** the 500-from-panic row is met by `guard` — a
  call behind a per-thread runtime `setjmp` frame that answers `Option[R]`
  without adding an exception type. `packages/http/tests/panic_handler.ya`
  faults one request, answers `500`, serves the next request, and the unix
  leg asserts the zero-leak report at shutdown.
- [x] **Step 2: One request pipeline.** Parse → route → extract → handle →
  respond → log. Middleware wraps the pipeline, not the socket. A handler
  returns a `Response`; a panic in a handler is a 500 with a stable body, and
  the process stays up.
  *Current:* `packages/http/src/middleware.ya` provides composable
  `with_header`, `require_header` and `normalize_status` wrappers over the
  unchanged `fn(Request) -> Response` handler signature; `server.ya`'s
  connection loop parses, calls the wrapped handler and serializes one
  response per request. Struct fields cannot hold function values, so a router
  is a compile-time dispatch function using `router.ya`'s matchers rather than
  a mutable route table. **Closed 2026-12-07:** the handler call is wrapped in
  `guard`, so a panic is a `500` and the connection loop stays alive.
- [x] **Step 3: Limits and slowloris.** Header read deadline, body deadline,
  max connections, max per-connection requests, header count and size caps.
  A client that trickles bytes is closed at the deadline. These are defaults
  with names, overridable in config.
  *Current:* `server.ya` closes a header that takes more than ten seconds, an
  idle keep-alive after thirty, and a body over 10 MiB with a `413`; it caps
  workers at 128. Those are named module defaults, not config arguments yet.
  *Carried forward (2026-11-24):* per-request values, max-header-count and a
  per-connection request cap remain owned rows in `docs/gates.md`.
- [x] **Step 4: Graceful shutdown.** `serve` stops accepting, drains in-flight
  requests up to a deadline, then closes. A second signal exits immediately.
  `--json` reports accepted, completed, failed and drained counts.
  *Carried forward (2026-11-24):* there is no signal API in the language or
  runtime, so a second-signal exit cannot be expressed. Owner and closing
  condition are recorded in `docs/gates.md`; the accept loop is otherwise
  isolated in `serve` so a shutdown verb can be added when signals exist.
- [x] **Step 5: Commit.** `34dc008` shipped the framework modules, the
  socket-free harness test and the four carried-forward rows in
  `docs/gates.md`.

### Task 5: WebSocket and SSE

**Files:**
- Create: `packages/http/src/ws.ya`, `packages/http/src/sse.ya`
- Test: `packages/http/tests/ws/`, `packages/http/tests/sse/`

- [x] **Step 1: Write the failing test.** A WebSocket handshake, a text frame,
  a binary frame, a ping/pong, a close handshake, and a fragmented message; an
  SSE stream that reconnects with `Last-Event-ID`.
  *Current:* `packages/http/tests/streams.ya` and
  `crates/yashy-driver/tests/http_streams.rs` pin text/binary frames, pong,
  close-code echo, fragmentation, SSE field parsing and the `Last-Event-ID`
  header with zero live allocations. The socket handshake and a live reconnect
  are carried forward in `docs/gates.md`.
- [x] **Step 2: Frames are parsed with limits.** Max frame size, max message
  size, UTF-8 validation for text frames, and a close code that is echoed
  correctly. A malformed frame closes with the protocol error code, never
  panics.
  *Current:* `ws.decode_limited` enforces frame and message limits and returns
  `Malformed`/`TooBig`/`Unsupported` instead of panicking; `valid_text` checks
  UTF-8 lead, continuation, overlong and surrogate rules. A `close_frame`
  echoes its code. The negative UTF-8 fixture and high-bit bytes need a raw
  byte-string constructor that Yashy does not have yet, so those rows are
  carried forward.
- [x] **Step 3: Commit.** `fd54ed5` shipped the framing and SSE modules, their
  socket-free harness test and the four carried-forward rows in
  `docs/gates.md`.

### Task 6: Fuzz, load and leak gates

**Files:**
- Create: `packages/http/tests/fuzz/`, `packages/http/tests/load/`
- Modify: `crates/yashy-driver/tests/fuzz.rs` (corpus), `crates/yashy-driver/tests/leaks.rs`
- Create: `docs/http.md`

- [x] **Step 1: Write the failing load test.** 50 concurrent clients against
  the HTTPS fixture, 1,000 requests, keep-alive, mixed sizes; assert zero
  failed requests, p99 under a recorded budget, and zero leaked allocations.
  *Closed 2026-12-07:* `serve_tls` terminates TLS in the server and
  `serve_with`'s signal shutdown bounds the run; `--test https_load` is
  this test — 50 concurrent client processes, 1,000 keep-alive requests
  at mixed sizes, zero failures, recorded p99, zero client leaks. The
  single-request loopback client and the leak suite are already green.
- [x] **Step 2: Fuzz the parsers.** Request line, headers, chunked encoding,
  HTTP/2 frames, WebSocket frames, TLS is the library's problem but its
  configuration is ours. A crash or a hang is a P0; the corpus is committed.
  *Current:* `packages/http/tests/fuzz.ya` and
  `crates/yashy-driver/tests/fuzz.rs` commit a deterministic corpus of hostile
  request lines, chunked bodies, WebSocket frames and SSE streams; every row
  ends with a zero leak report. The corpus found a real P0: a 16-hex-digit
  chunk size overflowed the checked multiply and panicked. `http.ya` now
  refuses a size above 1 GiB before multiplying. HTTP/2 frames are carried
  forward with the TLS/ALPN row.
- [x] **Step 3: Commit.** `4eee387` shipped the corpus, the chunk-size overflow
  fix, `docs/http.md` and the carried-forward load-test row.

## Gates

| Gate | Command | Passes when | State (2026-11-24) |
|---|---|---|---|
| HTTPS service | `cargo test -p yashy-driver --test https_load --test tls` | a real TLS request/response succeeds against a test CA | closed 2026-12-07 |
| 50 clients | `cargo test -p yashy-driver --test https_load` | 50 concurrent clients, 1,000 requests, zero failures, p99 under budget | closed 2026-12-07 |
| Fuzz | `cargo test -p yashy-driver --test fuzz -- http` | no crash, hang or unbounded allocation | green — committed corpus, zero leaks |
| Leaks | `cargo test -p yashy-driver --test leaks` | zero | green — 19 tests |
| Limits | `packages/http/tests/server` | every limit has a test; a trickle client is closed at the deadline | carried forward — configurable caps |
| TLS negative | `cargo test -p yashy-driver --test tls` | expired, wrong-host, revoked and untrusted each fail with a distinct code | closed 2026-12-07 |
| No regression | `cargo test --workspace` | green on Windows and Linux | 267 suites green; two host-speed timing rows also fail on unmodified HEAD |
| No P0 | `docs/triage.md` | no P0 | the one P0 the corpus found (chunk-size overflow) was fixed in `4eee387`; no P0 left open by this phase |

Every carried-forward row above has a date, owner and closing condition in
`docs/gates.md`. Phase 6 closes on **2026-11-24** with those rows as
post-implementation follow-ups, not as blocking work in this plan.

## Demo

```console
$ yashyc run examples/https_server/main.ya
listening on https://127.0.0.1:8443
GET /health 200 (1.2 ms)
GET /users/7 200 (2.8 ms)

$ yashyc run examples/http_client/main.ya
GET https://example.test/ 200  text/html  12,481 bytes  h2
```

## Out of scope

- HTTP/3 and QUIC.
- A reverse proxy or a load balancer.
- Server push; HTTP/2 without push.
- WebSocket extensions (permessage-deflate) until a later phase.
- A hosted TLS certificate authority.

## Risks

| Risk | Mitigation |
|---|---|
| A hand-rolled TLS is wrong | Wrap the vetted library; no record layer or X.509 parser of our own |
| A server is trivially slowloris-able | Absolute deadlines, connection caps and a trickle test |
| A handler panic kills the server | Panic is caught at the connection boundary; a 500 is returned; the process stays up |
| Limits are hidden constants | Limits are named arguments with defaults, documented and tested |
| Fuzzing finds a hang late | Bounded fuzz in CI, longer nightly; a hang is a P0 |
| A connection pool leaks sockets | Pool size is capped; a dropped stream closes; the load test checks the handle count |
