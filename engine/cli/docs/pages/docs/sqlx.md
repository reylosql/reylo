# Reylo vs. sqlx

> Compare Reylo with sqlx's compile-time query macros, then migrate queries incrementally on your existing sqlx pool and migrations.

Reylo runs on your sqlx pool and replaces sqlx's compile-time macros with full SQL type inference. See [all comparisons](https://reylo.dev/docs/compare):

| Capability | Reylo | sqlx |
| --- | --- | --- |
| Nested JSON & JSON Schema | Typed structs for `json_build_object` / `json_agg` trees and JSON Schema `CHECK` columns | Raw `serde_json::Value` unless mapped by hand |
| Cardinality | Inferred `.run()` return type (`Row`, `Option<Row>`, `Vec<Row>`, `u64`) | Caller picks `.fetch_one()`, `.fetch_optional()`, `.fetch_all()`, or `.execute()` |
| Expression & join nullability | Inferred across `COUNT(*)`, `COALESCE`, `WHERE` filters, views, unions, and outer joins | Expressions assumed nullable; requires `AS "col!"` overrides |
| Enums | Generated Rust enums from database enums, `CHECK` lists, and `CASE` expressions | Manual `sqlx::Type` derive for database enums; `String` for `CHECK` / `CASE` |
| Parameters | Named `:name` or positional `$1`; nullability checked at compile time | Positional `$1` / `?` only; `None` accepted for non-null columns until runtime |
| Migrations | Optional [Reylo Migrate](https://reylo.dev/docs/migrate) (`reylo::migrate!()`), or keep `sqlx::migrate!()` | `sqlx::migrate!()` runs hand-written SQL files |

## Migrating from sqlx

Reylo runs on your existing sqlx pool, connections, and transactions. Both macro families coexist in one crate, so you can convert queries without rewriting your app:

1. **Add the `reylo` crate alongside `sqlx`.** Match your sqlx version and database driver in `Cargo.toml` ([Setup](https://reylo.dev/docs/sqlx#setup)).
2. **Keep your pool, tests, and migrations untouched.** Existing pools and `#[sqlx::test]` databases work unchanged beside `sqlx::migrate!()`.
3. **Convert queries incrementally.** Swap `sqlx::query!` for `reylo::query!` or move reusable queries to `#[reylo::sql]` ([Queries](https://reylo.dev/docs/sqlx#queries)).
4. **Remove `AS "col!"` overrides and adjust call sites.** Drop redundant overrides and update callers from `.fetch_*()` to `.run()` ([Nullability and overrides](https://reylo.dev/docs/sqlx#nullability-and-overrides)).
5. **Update offline builds and CI.** Keep `cargo sqlx prepare` for remaining sqlx macros. Point converted queries at a migrated database or generated files ([Offline builds and CI](https://reylo.dev/docs/sqlx#offline-builds-and-ci)).
6. **Move migrations when ready.** Stay on `sqlx::migrate!()` or baseline [Reylo Migrate](https://reylo.dev/docs/sqlx#migrations) with `reylo migrate init`.

Converted and legacy queries share the same sqlx transaction:

```rust
let mut tx = pool.begin().await?;

// Converted to Reylo: Option<Row> and non-null post_count inferred
let user = reylo::query!(
    "select u.id, u.email, count(p.id) as post_count
     from users u
     left join posts p on p.author_id = u.id
     where u.id = $1
     group by u.id",
    user_id
)
.run(&mut *tx)
.await?;

// Remaining sqlx macros stay working in the same transaction
sqlx::query!("update users set last_seen_at = now() where id = $1", user_id)
    .execute(&mut *tx)
    .await?;

tx.commit().await?;
```

## Setup

Add `reylo` beside `sqlx` in `Cargo.toml`. Keep default features off when staying on sqlx migrations so Cargo skips `reylo-migrate` and preserves `serde_json` key order:

`Cargo.toml`:

```toml
[dependencies]
reylo = { version = "0.13", default-features = false, features = ["sqlx_0_9", "postgres", "macros", "chrono", "uuid"] }
sqlx = { version = "0.9", features = ["runtime-tokio", "postgres", "chrono", "uuid"] }
```

Enable `macros` plus the database and type features your queries use ([Rust setup](https://reylo.dev/docs/rust#install)). Postgres and MySQL work on sqlx 0.8 with `sqlx_0_8`, while SQLite requires sqlx 0.9.1 or later. Reylo requires Rust 1.94 or later.

Reylo reads `DATABASE_URL` from the environment or a `.env` file beside `Cargo.toml` ([Database](https://reylo.dev/docs/rust#database)). Everything else carries over unchanged:

- **Pools and connections:** Pass `&pool`, `&mut *tx`, or a generic `Acquire` connection straight to `.run()`.
- **Tests and migrations:** Keep `#[sqlx::test]` databases and `sqlx::migrate!()` unchanged while converting queries.
- **Errors:** Calling `.run()` returns `sqlx::Result<T>`, so existing `sqlx::Error` handling still matches.

## Queries

Each sqlx macro call converts to `reylo::query!` for inline calls or `#[reylo::sql]` for named modules.

### Macros and execution

How sqlx macros and executors map to Reylo:

| sqlx | Reylo |
| --- | --- |
| `sqlx::query!("… $1", id)` | `reylo::query!("… $1", id)` or `reylo::query!("… :id")` |
| `sqlx::query_as!(User, "… $1", id)` | `#[reylo::sql("… :id")] mod m { pub use super::User as Row; }` |
| `sqlx::query_scalar!("select count(*) from users")` | `reylo::query!("select count(*) as n from users").run(&pool).await?.n` |
| `.fetch_one(&pool)` | `.run(&pool)` (returns `Row` or `Option<Row>` by query) |
| `.fetch_optional(&pool)` | `.run(&pool)` (returns `Option<Row>` or `Vec<Row>` by query) |
| `.fetch_all(&pool)` | `.run(&pool)` (returns `Vec<Row>`) |
| `.fetch(&pool)` | `.stream(&pool)` (multi-row queries) |
| `.execute(&pool)` | `.run(&pool)` (returns `u64` affected rows) |

Inline `reylo::query!` accepts positional `$1` placeholders, so most `sqlx::query!` calls need only the macro name and `.run()` updated:

**sqlx**:

```rust
let count = sqlx::query_scalar!(
    r#"select count(*) as "n!" from posts where author_id = $1"#,
    author_id
)
.fetch_one(&pool)
.await?;
```

**Reylo**:

```rust
let count = reylo::query!(
    "select count(*) as n from posts where author_id = $1",
    author_id
)
.run(&pool)
.await?
.n;
```

Replace `sqlx::query_as!` with a `#[reylo::sql]` module that re-exports your struct as `Row`. Each field converts from its column through `Into`, so wrapper types implementing `From<T>` work directly:

**sqlx**:

```rust
let user = sqlx::query_as!(
    UserSummary,
    "select id, email, active from users where id = $1",
    id
)
.fetch_optional(&pool)
.await?;
```

**Reylo**:

```rust
#[reylo::sql("select id, email, active from users where id = :id")]
mod get_user {
    pub use super::UserSummary as Row;
}

let user = get_user::Query { id }.run(&pool).await?;
```

### Single rows and cardinality

With sqlx, you pick a fetch method per call. Reylo infers [cardinality](https://reylo.dev/docs/rust#results) directly from keys, aggregates, and `returning` clauses:

| Statement | sqlx | Reylo `.run()` |
| --- | --- | --- |
| Primary-key or unique-key lookup, or `limit 1` | `.fetch_one()` or `.fetch_optional()` | `Option<Row>` |
| Aggregate with no `group by`, or single-row `insert … returning` | `.fetch_one()` | `Row` |
| Multi-row `select`, or non-unique `update` / `delete … returning` | `.fetch_all()` (or `.fetch_optional()`) | `Vec<Row>` |
| Write without `returning` | `.execute()` | `u64` |

Two call sites change shape most often during migration:

- **Key lookups using `.fetch_one()`.** Reylo types a key lookup as `Option<Row>`, so handle `None` instead of matching `sqlx::Error::RowNotFound`.
- **Non-unique writes using `.fetch_optional()`.** An `update … returning` without a unique filter returns `Vec<Row>` instead of keeping the first row and dropping the rest. Add `limit 1` or match the `Vec` if multiple rows are possible.

Update callers that matched `RowNotFound` to handle `Option` directly:

**sqlx**:

```rust
let user = match sqlx::query!("select id, name from users where id = $1", id)
    .fetch_one(&pool)
    .await
{
    Ok(row) => Some(row),
    Err(sqlx::Error::RowNotFound) => None,
    Err(err) => return Err(err.into()),
};
```

**Reylo**:

```rust
let user = reylo::query!("select id, name from users where id = $1", id)
    .run(&pool)
    .await?;
```

If a single-row query ever returns a second row at runtime, `.run()` returns `reylo::UnexpectedRow` inside `sqlx::Error`.

### Nullability and overrides

With sqlx, expressions and views default to `Option<T>` unless you add `AS "col!"`. Reylo infers non-nullability across expressions, filters, and joins automatically.

Drop `AS "col!"` and `AS "col?"` suffixes when converting a query:

**sqlx**:

```rust
let stats = sqlx::query!(
    r#"
    select
        count(*) as "total!",
        coalesce(max(title), 'none') as "latest!"
    from posts
    where author_id = $1
    "#,
    author_id
)
.fetch_one(&pool)
.await?;
```

**Reylo**:

```rust
let stats = reylo::query!(
    "select count(*) as total, coalesce(max(title), 'none') as latest
     from posts
     where author_id = $1",
    author_id
)
.run(&pool)
.await?;
```

Reylo has no per-column `!` override syntax. If a column stays `Option<T>`, express the guarantee in SQL or handle `Option` in Rust:

- **Filter nulls in SQL:** Add `and col is not null` in `where` or wrap the expression in `coalesce()`.
- **Materialized views:** Materialized view columns stay nullable because rows reflect the last refresh ([Postgres limits](https://reylo.dev/docs/postgres#limits)). Wrap guaranteed columns in `coalesce()` or filter with `is not null`.

### Parameters

Reylo checks parameter types and nullability at compile time, so two habits from sqlx change:

- **Pass arguments by value.** Dereference `Copy` references such as `*id` for `&Uuid`, and pass text as `&str`.
- **Match nullable writes with `Option<T>` or a cast.** A parameter is nullable only when every use allows null. Writing into a nullable column types the parameter as `Option<T>`.

Pass `Some(val)` for a nullable column, or cast `:name::text` to require a non-null parameter and get a non-null `returning` column:

```rust
// nickname is nullable, so the parameter is Option<&str>
reylo::query!("update users set nickname = $1 where id = $2", Some(nick), *id)
    .run(&pool)
    .await?;

// Casting requires &str and infers returning nickname as String
let row = reylo::query!(
    "update users set nickname = :nick::text where id = :id returning nickname",
    nick = nick,
    id = *id
)
.run(&pool)
.await?;
```

Named parameters (`:name`) can repeat in one statement when every use agrees on the type and nullability. Cast optional filter parameters with `nullable(…)` ([Parameters](https://reylo.dev/docs/rust#parameters)).

### Enums, JSON, and arrays

Three inferred types tighten when moving from sqlx:

- **Enums from database types and `CHECK` constraints.** Database enums and `CHECK (status IN (...))` text columns become generated Rust enums ([Enums](https://reylo.dev/docs/rust#enums)). Use `#[reylo::reflect("posts.status")]` to share an enum across modules.
- **Typed JSON and `jsonb` columns.** Expressions like `jsonb_build_object()` and `jsonb_agg()` infer generated structs inside `sqlx::types::Json<T>` instead of `serde_json::Value` ([JSON](https://reylo.dev/docs/rust#json)). A `jsonb` column with a JSON Schema `CHECK` infers its schema struct, and `CHECK (jsonb_typeof(col) = 'object')` infers `Json<BTreeMap<String, Value>>`.
- **Outer-joined `array_agg`.** Calling `array_agg(p.title)` over a `left join` infers `Vec<Option<String>>`. SQL emits a `[NULL]` element when no joined row matches.

When comparing a `CHECK`-listed `text` column in a `where` clause, the parameter takes `&str` rather than the generated enum. Pass `reylo::Enum::label(status)` there:

```rust
#[reylo::reflect("posts.status")]
pub enum PostStatus {}

let posts = reylo::query!(
    "select id, title from posts where status = $1",
    reylo::Enum::label(status)
)
.run(&pool)
.await?;
```

## Migrations

Reylo reads the schema from your database regardless of which tool applied it. Keep `sqlx::migrate!()` with `default-features = false` in `Cargo.toml`, or move to [Reylo Migrate](https://reylo.dev/docs/migrate) for declarative schema diffing and shadow dry runs.

To switch from sqlx migrations, baseline a database sqlx already migrated and record it on production:

```terminal
# write reylo/schema.sql and init.sql from a database sqlx migrated
$ reylo migrate init

# record init.sql as run on production, running nothing
$ reylo migrate history push --url $PROD_URL
```

Run `history push` on staging and every other database too. Reylo Migrate skips `_sqlx_migrations` automatically ([`init`](https://reylo.dev/docs/migrate/cli#init)) and refuses any database whose schema differs from `init.sql`.

Once baselined, retire sqlx migrations:

- **Switch deploy commands.** Enable Reylo's `migrate` feature and replace `sqlx::migrate!().run(&pool)` with `reylo::migrate!().run(&pool)`, or run `reylo migrate deploy` in CI.
- **Delete old migration files.** Remove `migrations/` and drop `_sqlx_migrations` once nothing reads it (`drop table if exists _sqlx_migrations;`).

## Offline builds and CI

Keep `cargo sqlx prepare` and `.sqlx/` for any sqlx macros left in the crate. Converted Reylo queries cache their analyses in `reylo/.cache/` instead of `.sqlx/` ([Offline builds](https://reylo.dev/docs/rust#offline-builds)).

Check two differences when adapting CI or Docker builds:

- **Reachable `DATABASE_URL` wins over the cache.** If CI points `DATABASE_URL` at an empty test database, Reylo queries it instead of reading `reylo/.cache/`. Apply migrations first or unset `DATABASE_URL` when building offline.
- **Unreachable URLs match one database.** An unreachable `DATABASE_URL` only reads entries cached for that same server identity ([Offline builds and cache](https://reylo.dev/docs/deployment#offline-builds)). With no URL set at all, the macro reads the newest cached entry per statement.

For CI and container builds, choose one of two setups:

- **Compile against a migrated database in CI.** Start your database service, run migrations, and run `cargo check` or `cargo test`. This verifies every query against the live schema.
- **Generate a module for zero-database builds.** Move queries into `.sql` files and commit `src/queries.rs` generated by [`reylo generate:rust-sqlx`](https://reylo.dev/docs/rust#codegen). Check freshness in CI against your migrated database:

```sh
reylo generate:rust-sqlx --out src/queries.rs && git diff --exit-code
```

## Subtle differences

Audit converted code for these differences that change runtime behavior or types:

| Pattern | What to watch for |
| --- | --- |
| Missing row on `.fetch_one()` | Key lookups return `Option<Row>` instead of `sqlx::Error::RowNotFound`. Handle `None` rather than matching `RowNotFound` |
| Multi-row query on `.fetch_optional()` | Non-unique queries return `Vec<Row>` instead of discarding extra rows. Add `limit 1` if one row is intended |
| Extra row on a single-row query | Returning a second row where cardinality allows one produces `reylo::UnexpectedRow` inside `sqlx::Error` |
| Parameter references and nulls | Pass owned values (`*id` for `&Uuid`) and `&str` for text. Nullable writes take `Option<T>` unless cast like `:name::text` |
| `CHECK` enum in `WHERE` | Output columns and writes use the generated enum, while `WHERE` comparisons take `&str` via `reylo::Enum::label(val)` |
| Unnamed columns | Expressions such as `select count(*)` require an alias (`as total`) in Rust |
| `serde_json` map key order | Enabling the default `migrate` feature turns on `serde_json/preserve_order` across the crate. Keep `default-features = false` if you stay on `sqlx::migrate!()` and expect sorted JSON keys |
| Error matching | `.run()` returns `sqlx::Result<T>`, so `sqlx::Error` and database error code checks work unchanged |
