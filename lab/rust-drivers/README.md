# What each Rust driver costs

The same reads on sqlx and on tokio-postgres, over a line with a delay added to each round trip, and the time a small app of 40 queries takes to build on each.

```sh
PGURL=postgres://postgres@127.0.0.1:25432/postgres ./run.sh reads    # about two minutes
PGURL=postgres://postgres@127.0.0.1:25432/postgres ./run.sh builds   # about ten minutes, on an idle machine
```

`PGURL` names a throwaway Postgres 18 as its superuser. `src/common.rs` holds the proxy that adds the delay: each chunk leaves a fixed time after it arrived, so messages sent together arrive together. `src/bin/dropped.rs` shows what a connection is worth after a query on it is dropped part-way.
