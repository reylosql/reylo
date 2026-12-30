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

Reylo runs on your existing sqlx pool, connections, and transactions. Both kinds of macro work in one crate, so you can convert queries without rewriting your app:

1. **Add the `reylo` crate alongside `sqlx`.** Match your sqlx version and database driver in `Cargo.toml` ([Setup](https://reylo.dev/docs/sqlx#setup)).
2. **Keep your pool, tests, and migrations untouched.** Existing pools and `#[sqlx::test]` databases work unchanged beside `sqlx::migrate!()`.
3. **Convert queries incrementally.** Swap `sqlx::query!` for `reylo::sqlx::query!` or move reusable queries to `#[reylo::sqlx::sql]` ([Queries](https://reylo.dev/docs/sqlx#queries)).
4. **Remove `AS "col!"` overrides and adjust call sites.** Drop redundant overrides and update callers from `.fetch_*()` to `.run()` ([Nullability and overrides](https://reylo.dev/docs/sqlx#nullability-and-overrides)).
5. **Update offline builds and CI.** Keep `cargo sqlx prepare` for remaining sqlx macros. Configure `SQLX_OFFLINE=true` for offline builds or `REYLO_REQUIRE_LIVE=1` for live CI checks ([Offline builds and CI](https://reylo.dev/docs/sqlx#offline-builds-and-ci)).
6. **Move migrations when ready.** Stay on `sqlx::migrate!()` or baseline [Reylo Migrate](https://reylo.dev/docs/sqlx#migrations) with `reylo migrate init`.

Converted and legacy queries share the same sqlx transaction:

```rust
let mut tx = pool.begin().await?;

// Converted to Reylo: Option<Row> and non-null post_count inferred
let user = reylo::sqlx::query!(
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

Add `reylo` beside `sqlx` in `Cargo.toml`:

`Cargo.toml`:

```toml
[dependencies]
reylo = { version = "0.13", features = ["chrono", "uuid"] }
sqlx = { version = "0.9", features = ["runtime-tokio", "postgres", "chrono", "uuid"] }
```

Turn on the features for your database and the types your queries use ([Rust setup](https://reylo.dev/docs/rust#install)). To skip building `reylo-migrate`, set `default-features = false`, and add `macros` with your sqlx version and database.

Postgres and MySQL also work on sqlx 0.8. SQLite needs sqlx 0.9.1 or later. Reylo needs Rust 1.94 or later, and reads `DATABASE_URL` from the environment or the crate's own `.env` file ([Database](https://reylo.dev/docs/rust#database)). Everything else stays as it is:

- **Pools and connections:** Pass `&pool`, `&mut *tx`, or a generic `Acquire` connection straight to `.run()`.
- **Tests and migrations:** Keep `#[sqlx::test]` databases and `sqlx::migrate!()` unchanged while converting queries.
- **Errors:** Calling `.run()` returns `sqlx::Result<T>`, so existing `sqlx::Error` handling still matches.

## Queries

Each sqlx macro call becomes an inline `reylo::sqlx::query!`, or a named module with `#[reylo::sqlx::sql]`.

### Macros and execution

How sqlx macros and executors map to Reylo:

| sqlx | Reylo |
| --- | --- |
| `sqlx::query!("… $1", id)` | `reylo::sqlx::query!("… $1", id)` or `reylo::sqlx::query!("… :id")` |
| `sqlx::query_as!(User, "… $1", id)` | `#[reylo::sqlx::sql("… :id")] mod m { pub use super::User as Row; }` |
| `sqlx::query_scalar!("select count(*) from users")` | `reylo::sqlx::query!("select count(*) as n from users").run(&pool).await?.n` |
| `.fetch_one(&pool)` | `.run(&pool)` (returns `Row` or `Option<Row>` by query) |
| `.fetch_optional(&pool)` | `.run(&pool)` (returns `Option<Row>` or `Vec<Row>` by query) |
| `.fetch_all(&pool)` | `.run(&pool)` (returns `Vec<Row>`) |
| `.fetch(&pool)` | `.stream(&pool)` (multi-row queries) |
| `.execute(&pool)` | `.run(&pool)` (returns `u64` affected rows) |

An inline `reylo::sqlx::query!` takes positional `$1` placeholders. For most `sqlx::query!` calls, only the macro's name and `.run()` change:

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
let count = reylo::sqlx::query!(
    "select count(*) as n from posts where author_id = $1",
    author_id
)
.run(&pool)
.await?
.n;
```

Replace `sqlx::query_as!` with a `#[reylo::sqlx::sql]` module that re-exports your struct as `Row`. Each field converts from its column through `Into`, or into a `Uuid` from bytes or text. A mismatch fails to compile, and the error names the column:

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
#[reylo::sqlx::sql("select id, email, active from users where id = :id")]
mod get_user {
    pub use super::UserSummary as Row;
}

let user = get_user::Query { id }.run(&pool).await?;
```

### Single rows and cardinality

With sqlx, you pick a fetch method per call. Reylo infers [cardinality](https://reylo.dev/docs/rust#results) from keys, aggregates, and `returning` clauses:

| Statement | sqlx | Reylo `.run()` |
| --- | --- | --- |
| Primary-key or unique-key lookup, or `limit 1` | `.fetch_one()` or `.fetch_optional()` | `Option<Row>` |
| Aggregate with no `group by`, or single-row `insert … returning` | `.fetch_one()` | `Row` |
| Multi-row `select`, or non-unique `update` / `delete … returning` | `.fetch_all()` (or `.fetch_optional()`) | `Vec<Row>` |
| Write without `returning` | `.execute()` | `u64` |

Two kinds of call change most often:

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
let user = reylo::sqlx::query!("select id, name from users where id = $1", id)
    .run(&pool)
    .await?;
```

If a single-row query ever returns a second row at runtime, `.run()` returns `reylo::UnexpectedRow` inside `sqlx::Error`.

### Nullability and overrides

With sqlx, expressions and views default to `Option<T>` unless you add `AS "col!"`. Reylo infers what can't be null across expressions, filters, and joins.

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
let stats = reylo::sqlx::query!(
    "select count(*) as total, coalesce(max(title), 'none') as latest
     from posts
     where author_id = $1",
    author_id
)
.run(&pool)
.await?;
```

Reylo has no `!` override for a column. If a column stays `Option<T>`, rule out null in SQL, or handle the `Option` in Rust:

- **Filter nulls in SQL:** Add `and col is not null` in `where` or wrap the expression in `coalesce()`.
- **Materialized views:** Their columns stay nullable, because their rows are from the last refresh ([Postgres limits](https://reylo.dev/docs/postgres#limits)). If a column is never null, wrap it in `coalesce()` or filter with `is not null`.

### Parameters

Reylo checks parameter types and nullability at compile time, so two habits from sqlx change:

- **Pass arguments by value.** Dereference `Copy` references such as `*id` for `&Uuid`, and pass text as `&str`.
- **Match nullable writes with `Option<T>` or a cast.** A parameter is nullable only when every use allows null. Writing into a nullable column types the parameter as `Option<T>`.

Pass `Some(val)` for a nullable column. Or cast with `:name::text`, which makes both the parameter and its `returning` column non-null:

```rust
// nickname is nullable, so the parameter is Option<&str>
reylo::sqlx::query!("update users set nickname = $1 where id = $2", Some(nick), *id)
    .run(&pool)
    .await?;

// Casting requires &str and infers returning nickname as String
let row = reylo::sqlx::query!(
    "update users set nickname = :nick::text where id = :id returning nickname",
    nick = nick,
    id = *id
)
.run(&pool)
.await?;
```

A named parameter (`:name`) can repeat in a statement if one type fits every use. It's nullable only when every use allows null. Cast an optional filter's parameter with `nullable(…)` ([Parameters](https://reylo.dev/docs/rust#parameters)).

### Enums, JSON, and arrays

Three types get stricter when you move from sqlx:

- **Enums from database types and `CHECK` constraints.** Database enums and `CHECK (status IN (...))` text columns become generated Rust enums ([Enums](https://reylo.dev/docs/rust#enums)). Use `#[reylo::reflect("posts.status")]` to share an enum across modules.
- **Typed JSON and `jsonb` columns.** Expressions like `jsonb_build_object()` and `jsonb_agg()` infer generated structs inside `sqlx::types::Json<T>` instead of `serde_json::Value` ([JSON](https://reylo.dev/docs/rust#json)). A `jsonb` column with a JSON Schema `CHECK` infers its schema struct, and `CHECK (jsonb_typeof(col) = 'object')` infers `Json<BTreeMap<String, Value>>`.
- **Outer-joined `array_agg`.** Calling `array_agg(p.title)` over a `left join` infers `Vec<Option<String>>`. When no joined row matches, SQL returns one `NULL` element.

For text and text-array parameters, a declared `Params` binds the label of a reflected enum or a query's enum, unless the type already converts to `String`.

An inline `reylo::sqlx::query!` can't name its own enum. Import `reylo::Enum`, then pass `.label()` for a text parameter or `.cast()` for an enum:

**Named module**:

```rust
#[reylo::reflect("posts.status")]
pub enum PostStatus {}

#[reylo::sqlx::sql("select id, title from posts where status = :status")]
mod posts_by_status {
    pub struct Params { pub status: crate::PostStatus }
}

let posts = posts_by_status::Query { status }.run(&pool).await?;
```

**Inline query!**:

```rust
use reylo::Enum;

let posts = reylo::sqlx::query!(
    "select id, title from posts where status = $1",
    status.label()
)
.run(&pool)
.await?;
```

## Migrations

Reylo reads the schema from your database, whichever tool applied it. Keep `sqlx::migrate!()`, or move to [Reylo Migrate](https://reylo.dev/docs/migrate) to diff a declared schema and dry-run deploys on a shadow database.

To switch, start from a database sqlx already migrated, then record the baseline on production:

```terminal
# write reylo/schema.sql and init.sql from a database sqlx migrated
$ reylo migrate init

# record init.sql as run on production, running nothing
$ reylo migrate history push --url $PROD_URL
```

Run `history push` on staging and every other database too. Reylo Migrate leaves out `_sqlx_migrations` ([`init`](https://reylo.dev/docs/migrate/cli#init)). It refuses any database whose schema differs from `init.sql`.

Then retire sqlx's migrations:

- **Switch deploy commands.** Enable Reylo's `migrate` feature and replace `sqlx::migrate!().run(&pool)` with `reylo::migrate!().run(&pool)`, or run `reylo migrate deploy` in CI.
- **Delete old migration files.** Remove `migrations/` and drop `_sqlx_migrations` once nothing reads it (`drop table if exists _sqlx_migrations;`).

## Offline builds and CI

Keep `cargo sqlx prepare` and `.sqlx/` for any sqlx macros left in the crate. Reylo caches its queries' analyses in `reylo/.cache/` instead ([Offline builds](https://reylo.dev/docs/rust#offline-builds)).

To read only `reylo/.cache/`, export `REYLO_OFFLINE=1` or `SQLX_OFFLINE=true`. It works even when `DATABASE_URL` points at a reachable, empty test database:

```sh
SQLX_OFFLINE=true DATABASE_URL=postgres://postgres@localhost/test cargo test
```

How offline mode works:

- **Environment only:** Both variables take `1`, or `true` in any case, from the process environment, never from `.env`. An empty `REYLO_OFFLINE` defers to `SQLX_OFFLINE`. Any other value of `REYLO_OFFLINE` wins.
- **No-URL cache lookup:** Offline mode skips `direct_url`, and fails on a missing entry. Cargo watches these variables, but not the cache files. If cached entries change while you're offline, rebuild fresh.
- **Overrides and conflicts:** With `--url`, or inside `reylo migrate deploy --dry-run`, Reylo ignores offline mode. Offline mode with `REYLO_REQUIRE_LIVE=1` fails before it looks up a URL, unless one of those overrides it.

To build in Docker or CI with no database, do one of these:

- **Commit the crate's cache:** Build fresh from an empty cache, against a migrated dev database. Stage only `reylo/.cache/queries/*.json` under that crate with `git add -f`, and review the files before you commit.
- **Generate a module:** Move queries into `.sql` files, and commit the `src/queries.rs` that [`reylo generate:rust-sqlx`](https://reylo.dev/docs/rust#codegen) writes.

A plain `cargo check` may not reach the database. It can use cached results, or inherit `SQLX_OFFLINE=true`. To check migrations live in CI, compile fresh against a migrated database with `REYLO_REQUIRE_LIVE=1`:

```sh
REYLO_OFFLINE=0 REYLO_REQUIRE_LIVE=1 cargo check
```

If you commit generated modules, generate them again from the migrated database instead, and fail if they changed:

```sh
REYLO_OFFLINE=0 REYLO_REQUIRE_LIVE=1 reylo generate:rust-sqlx --out src/queries.rs && git diff --exit-code
```

## Subtle differences

These differences change types, or behavior at run time. Check converted code for each:

| Pattern | What to watch for |
| --- | --- |
| Missing row on `.fetch_one()` | Key lookups return `Option<Row>` instead of `sqlx::Error::RowNotFound`. Handle `None` instead of matching `RowNotFound` |
| Multi-row query on `.fetch_optional()` | Non-unique queries return `Vec<Row>` instead of discarding extra rows. Add `limit 1` if one row is intended |
| Extra row on a single-row query | A second row where the cardinality allows one is `reylo::UnexpectedRow`, inside `sqlx::Error` |
| Parameter references and nulls | Pass owned values (`*id` for `&Uuid`) and `&str` for text. Nullable writes take `Option<T>` unless cast like `:name::text` |
| `CHECK` enum in `WHERE` | In `#[reylo::sqlx::sql]`, a declared `Params` binds the label of a reflected enum or a query's enum for `text` and `text[]`, unless the type already converts into `String`. An inline `reylo::sqlx::query!` needs `.label()` for text or `.cast()` for enums. Import `reylo::Enum` first |
| Unnamed columns | Expressions such as `select count(*)` require an alias (`as total`) in Rust |
| `serde_json` map key order | On Cargo resolver 2 or 3, the default `migrate` feature no longer changes `serde_json`'s key order at run time. Resolver 1 can still unify host dependencies. If that affects you, set `default-features = false` |
| Error matching | Calling `.run()` returns `sqlx::Result<T>`, so `sqlx::Error` and database error code checks work unchanged |
