# 20. The shop service, piece by piece

## What you will learn

- How the worked example under `examples/shop` is put together: an HTTP
  front door, a SQLite store, checksummed migrations, and a bounded pool.
- Why a migration is a file with a checksum, and how editing an applied
  one is caught before it runs.
- Why the pool counts connections instead of holding them, and what its
  snapshot says.
- How `yashyc task db.migrate` applies the shop's migrations from disk.

The shop is the tutorial's graduation piece: every chapter before this one
put one idea in your hands, and the shop uses all of them at once. This
chapter walks its four moving parts. The runnable blocks are miniatures
that use only the standard library, so they run anywhere; each one is the
same shape the shop itself uses, and the prose names the real file behind
it. Read the chapter with `examples/shop` open beside you.

## Migrations are files with checksums

A migration is a `.sql` file. Applying it is recorded in a ledger — one
`name=checksum` line per applied migration, the checksum being the
SHA-256 of the file's bytes — so editing a migration after it ran is a
hard error, not a silent drift. The shop's ledger lives in the database
itself (`schema_migrations`, written by `db.migrate` below); the miniature
here keeps it in a string, which is all the real ledger is besides where
it is stored:

```yashy
import hash;

import text;

fn checksum(string sql) -> string {
    return text.hex_encode(hash.sha256(string.to_bytes(sql)));
}

fn main() {
    const sql = "create table t (id int);";
    const record = "0001_init=" + checksum(sql);
    print(record);
    // => 0001_init=6763d95cef9af671c4f46fbcf95211f2c753611598b5ad0ffa88848e70444243
    print(record == "0001_init=" + checksum(sql));
    // => true
    print(record == "0001_init=" + checksum(sql + " -- edited"));
    // => false
}
```

The last line is the whole integrity story: the recorded checksum and a
recomputed one disagree, and the migration runner refuses to touch the
database. In the shop this is `apply` in `packages/db/src/migrate.ya`,
and `load_from_dir` there reads `migrations/*.sql` from disk in filename
order, so adding a migration is adding a file — no registry to edit.

## The pool counts; it does not hold

The shop's pool tracks connection *ids*, not sockets: `open` counts
connections checked out, `idle` counts returned ones waiting to be
closed, and `max` caps the first. Exhaustion is a typed `Busy` error
(`db.error`), never a hang. The miniature keeps the same counts and the
same snapshot rendering:

```yashy
fn snapshot(int open, int idle, int max) -> string {
    return "open=" + str_from_i64(open) + " idle=" + str_from_i64(idle)
    + " max=" + str_from_i64(max);
}

fn acquire(int open, int max) -> string {
    if open >= max {
        return "busy";
    }
    return "acquired";
}

fn main() {
    print(snapshot(2, 0, 10));
    // => open=2 idle=0 max=10
    print(acquire(2, 10));
    // => acquired
    print(acquire(10, 10));
    // => busy
}
```

The real pool (`packages/db/src/pool.ya`) carries the same counts plus
its timeout policy — how long an acquirer may wait, how long an idle
connection may sit before `reap_idle` closes it — and an exit report for
shutdown logs. It never blocks: a caller that wants to wait polls, on its
own clock, which is the only clock a count can honestly consult.

## Routing is a table

There is no web framework magic in the shop. A request is a method, a
target and a body; the handler is a chain of comparisons over those three
strings, and each arm answers a `Response` value the server writes back:

```yashy
fn route(string method, string target) -> string {
    if method == "GET" && target == "/products" {
        return "list products";
    }
    if method == "POST" && target == "/products" {
        return "create product";
    }
    if method == "DELETE" && target == "/products" {
        return "delete products";
    }
    return "not found";
}

fn main() {
    print(route("GET", "/products"));
    // => list products
    print(route("POST", "/products"));
    // => create product
    print(route("GET", "/nope"));
    // => not found
}
```

That is `operate` in `examples/shop/main.ya` with the database calls
folded away: same comparisons, same fallthrough to a 404-shaped answer.
Keeping the handler a plain function is what lets the shop's smoke test
drive it without a socket — the miniature above is run the same way, by
calling it.

## Running the real thing

The shop's `yashy.toml` exposes its migration step as a project task:

```text
[tasks]
"db.migrate" = ["run tools/migrate.ya -- shop.db"]
```

```text
yashyc task db.migrate   # applies migrations/*.sql to shop.db, once each
yashyc run main.ya       # the service itself (see examples/shop/README.md)
yashyc test              # the smoke test: migrate, insert, list, delete
```

The task runs `tools/migrate.ya`, which loads the directory with
`migrate.load_from_dir`, reads the applied set back out of
`schema_migrations`, renders the pending script with
`migrate.pending_sql` (schema, each unapplied migration, its record with
a timestamp), and executes it. Running it twice applies nothing the
second time — the ledger in the database is the source of truth, so the
tool is safe to run on every deploy.

Where to next: `examples/shop/main.ya` for the service,
`packages/db/src/migrate.ya` for the ledger, and chapter 12 for the CLI
verbs the shop is built from.
