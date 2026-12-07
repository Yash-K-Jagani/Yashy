# Shop

A complete persistence example: HTTP + SQLite + checksummed migrations.

```console
$ yashyc run main.ya
shop-ok
```

With a port argument the same program serves the CRUD operations:

```console
$ yashyc run main.ya listen 8443
```

`load.ya` is a single load worker (`load <port> <count>`): it holds one
keep-alive connection for `count` GETs, prints one `latency_us` line per
request and a final `ok/total` line. The 50-client load gate runs 50 of
these workers concurrently against the bounded (`max_workers = 50`)
server over the file-backed store (`YASHY_SHOP_DB`, default `shop.db`);
see `--test shop_load`.
