# Reylo

Compile-time SQL type inference for Rust, on sqlx, tokio-postgres, tiberius, or clickhouse. Write one-shot queries inline with `reylo::query!`, or attach `#[reylo::sql]` to a module for named, reusable query types:

```rust
let id: i32 = 1;
let user = reylo::query!("select name from users where id = $1", id)
    .run(&pool)
    .await?;

#[reylo::sql("select id, name, email from users where id = :id::int")]
pub mod get_user {}

// user: Option<get_user::Row>
let user = get_user::Query { id: 1 }.run(&pool).await?;
```

Reylo reads your SQL alongside your database catalog at compile time. Each query runs on your existing sqlx pool, connection, or transaction, or on your driver's client:

- **Nested JSON structs:** `json_build_object`, `json_agg`, and JSON Schema `CHECK` constraints become typed Rust structs instead of `serde_json::Value`.
- **Inferred enums:** Postgres enums, `CHECK` lists, `CASE` expressions, and MySQL `ENUM` columns become Rust enums with type-checked `.cast()`.
- **Inferred cardinality:** `.run()` returns `Row`, `Option<Row>`, `Vec<Row>`, or `u64` based on the query. An extra row fails with `reylo::UnexpectedRow`.
- **Dynamic queries:** a list query's own `filter!` and `order_by!` add checked SQL to it at run time, with [`.limit()`, `.offset()`, and `.count()`](https://reylo.dev/docs/rust#dynamic-queries).
- **SQL nullability:** tracks outer joins, `COALESCE`, `IS NOT NULL` predicates, aggregates, and `nullable(...)` parameters.
- **Five databases:** Postgres, MySQL, and SQLite on sqlx 0.9 (Postgres and MySQL on 0.8 too), SQL Server on [tiberius](https://reylo.dev/docs/rust#tiberius), and ClickHouse on the [clickhouse](https://reylo.dev/docs/rust#clickhouse) crate.
- **Your driver:** on Postgres, the macros run on [tokio-postgres](https://reylo.dev/docs/rust#tokio-postgres) in a crate that depends on it.

## Setup

Install `reylo` and `sqlx` 0.9 with Cargo:

```sh
cargo add reylo --features jiff,uuid
cargo add sqlx@0.9 --features runtime-tokio,postgres
```

Enable optional features for the databases and types your queries use:

| Category | Features |
| --- | --- |
| Database | `postgres` (default), `mysql`, `sqlite` |
| Driver | `sqlx_0_9` (default), `sqlx_0_8`, `tokio_postgres_0_7`, `tiberius_0_13`, `clickhouse_0_15` |
| Dates and UUIDs | `jiff`, `chrono`, `time`, `uuid` |
| Decimals | `rust_decimal`, `bigdecimal` |
| Network and bits | `ipnetwork`, `ipnet`, `mac_address`, `bit-vec` |
| Vectors | `pgvector` |
| Macros | `macros` (default): `query!`, `#[sql]`, and `#[reflect]` |
| Migrations | `migrate` (default) |

When your crate's `Cargo.toml` enables multiple date features, `jiff` takes precedence over `chrono`, then `time`. Other crates in the workspace don't change that, unless your crate has an optional feature that enables another one. To pick a library yourself, set [`rust.codecs`](https://reylo.dev/docs/configuration#rustcodecs) in `.reylo.yaml`. To name types like `jiff::Timestamp` directly in app code, add the dependency:

```sh
cargo add jiff@1
```

For [sqlx 0.8](https://reylo.dev/docs/rust#install), set `default-features = false` and enable `sqlx_0_8` alongside your database and `macros` features. To use tokio-postgres without sqlx, do the same with `tokio_postgres_0_7`, which turns on `postgres`.

Set `DATABASE_URL` to your development database (or put it in `.env`) and build. Analyses are cached in `reylo/.cache/` for offline rebuilds.

## Codegen and build scripts

To keep SQL in `.sql` files instead of inline strings, generate one Rust module file with the [CLI](https://reylo.dev/docs/cli):

```sh
reylo generate:rust-sqlx --out src/queries.rs
reylo generate:rust-tokio-postgres --out src/queries.rs
```

To generate into Cargo's `OUT_DIR` without committing generated files, call `reylo_build::rust_sqlx()` or `reylo_build::rust_tokio_postgres()` from `build.rs` with [`reylo-build`](https://crates.io/crates/reylo-build).

## Migrations

With the default `migrate` feature, `reylo::migrate!()` embeds your project's migrations and runs them on your sqlx pool:

```rust
let applied = reylo::migrate!().run(&pool).await?;
```

On tokio-postgres, pass your client:

```rust
let applied = reylo::migrate!().run(&mut client).await?;
```

## Documentation

- [Usage with Rust](https://reylo.dev/docs/rust)
- [Inference reference](https://reylo.dev/docs/inference)
- [API docs on docs.rs](https://docs.rs/reylo)
- [GitHub repository](https://github.com/reylosql/reylo)
