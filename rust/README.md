# Reylo for Rust

Write one-shot queries inline with `reylo::query!`, or attach `#[reylo::sql]` to a module for named, reusable query types:

```rust
let id: i32 = 1;
let user = reylo::query!("select name from users where id = $1", id)
    .run(&pool)
    .await?;

#[reylo::sql("select id, name, nickname from users where id = :id")]
pub mod get_user {
    impl Row {
        pub fn display_name(&self) -> &str {
            self.nickname.as_deref().unwrap_or(&self.name)
        }
    }
}

let user = get_user::Query { id: 2 }.run(&pool).await?;   // Option<get_user::Row>

pub async fn find(pool: &sqlx::PgPool, id: i32) -> sqlx::Result<Option<get_user::Row>> {
    get_user::Query { id }.run(pool).await
}
```

Both macros share one compile-time analysis and one offline cache (`reylo/.cache/`), and run on the driver the crate depends on: sqlx (a pool, connection, or transaction) or, on Postgres, tokio-postgres (a client or a transaction), and on SQL Server and ClickHouse, tiberius and the `clickhouse` crate. The macro reads which of Postgres's two off the crate's own manifest where the build has both on (`engine/native/src/project/manifest.rs`), and a crate with both names one, as `reylo::sqlx::query!` or `reylo::tokio_postgres::query!`. `.github/scripts/rust-drivers-check.sh` builds a crate for each way to depend on one.

The module holds:

- `Query`, the statement's parameters, one field per `:name`, a text parameter a `&str`. Its `.run(executor)` returns what the statement's cardinality says: `Row` for exactly one row, `Option<Row>` for at most one, `Vec<Row>` for any number, and the number of rows changed for a write that returns none; a second row where the cardinality allows one is an error, `reylo::UnexpectedRow`, never a row dropped. A query of any number of rows also has `.stream(executor)`, its rows one at a time. A statement with no parameters has a unit `Query`: `list_users::Query.run(&pool)`. The struct is also named `Params`, the name compiler errors use.
- `Row`, one row, which derives `Debug` and `Clone`; `PartialEq`, unless a column is a `jiff::Span`, which has none; and serde's `Serialize`, unless a column's Rust type has no serde form (Postgres `money` and `oid`, and where jiff is off Postgres `interval` and MySQL `TIME`). A write that returns no rows has none.
- `SQL`, the statement, without the comment naming its file that sqlx sends it with.
- An enum for each database enum the statement reads or binds (`users_by_mood::Mood`): a Postgres enum type, a text column whose `CHECK` lists its values, a MySQL `ENUM`, or a list the statement names, as `case … then 'a' else 'b' end`. Its variants are its values in PascalCase (`send_email` and `send-email` are `SendEmail`), and a value that is no Rust name that way, or that would share its name with another, is spelled out after a `_` (`_1st`; `_send_5f_email` and `_send_2d_email` together), so no two values share a name and none depends on the values' order (`rust/reylo-build/src/names.rs`). Each implements `reylo::Enum`, whose `.cast()` turns one query's value into another's. A Postgres enum type's value casts only into an enum of the same type, and a list's into any enum with a variant for each of its values (`reylo::HasLabel`, checked as a trait bound): a list with more values, or a Postgres enum type that has them all. Any other cast fails to compile.
- A struct for each JSON object the statement builds and each unnamed row a Postgres array holds, named after its column, which is singular for a list's elements (`posts` holds `Post`s) unless another item has that name.
- Whatever the crate writes inside the braces, which sees the items of the module around it. A `pub struct Row { … }` with some of the row's fields gives those fields the crate's types: an enum of the crate's own for a column of a database enum, matched variant by variant (one it lacks, or one beyond the database's values, fails to compile), and any other type through `Into`. A `pub struct Params { … }` does the same for parameters, and `pub use crate::jobs::QueryJob as Row;` makes the crate's struct the whole row, an enum field through `reylo::Enum::cast`.

`reylo::migrate!()` compiles the project's migrations into the crate, with their lock and `reylo/schema.sql` (the `migrate` feature, a default one): `.run(&pool)` runs `reylo migrate deploy` with them on the pool's database and returns the names it ran, and `.status(&pool)` runs `reylo migrate status`. Both are the command's own code (`reylo-migrate` without its `cli` feature, so without the command line's clients, shadow databases or diff engine), over one connection of the pool's (`rust/reylo/src/migrate/on_sqlx.rs`), or over the app's own tokio-postgres client (`on_tokio.rs`), and `rust/reylo/tests/migrate.rs` holds each against the command line on the same database.

A query that returns a list has three macros of its own in its module, `query!`, `filter!` and `order_by!`, which make and add to a `reylo::List` (`reylo/src/list.rs`): the statement inside one of Reylo's, each clause's values bound after its own. The database checks each clause as the crate compiles, around the query it goes on (`reylo-build/src/clauses.rs`, `reylo-macros/src/list.rs`). How a driver binds and runs a list is in `reylo/src/list/`.

`#[reylo::reflect("public.mood")]` on an enum of the crate's own, or `#[reylo::reflect("posts.status")]` for a column a `CHECK` or a MySQL `ENUM` lists values for (the database says which a name is; a name that is both is the type, and the column is written with its schema), checks its variants against the database's values, fills in an empty one, and implements `reylo::Enum` and sqlx's `Type`, `Encode` and `Decode` for it. In a file `reylo generate:rust-sqlx --out` or `reylo-build` writes, each Postgres enum type is declared once, in `enums`, in a module named after its schema (`queries::enums::public::Mood`, the public schema's also at the top, `queries::Mood`), which each query's module names as its own.

A misspelt, missing or mistyped parameter is Rust's own error on the struct literal (``struct `get_user::Params` has no field named `user_id` ``, with the fields it has). A statement the database refuses is one error at the statement, and the items written inside its module add none of their own.

| Crate | What it is |
| --- | --- |
| `reylo-macros` | Procedural macros for `reylo`: inline `reylo::query!`, `#[reylo::sql]` query modules, `#[reylo::reflect]` enums, and `reylo::migrate!()` |
| `reylo` | The run time, which a crate depends on: the macro, `Exact`, and the crates the expansion names. Its features `sqlx_0_9` (the default) and `sqlx_0_8` name the sqlx it runs on, `tokio_postgres_0_7` turns on tokio-postgres beside it or in its place, `tiberius_0_13` tiberius, with SQL Server's engine and client, and `clickhouse_0_15` the clickhouse crate, with ClickHouse's; `postgres` (the default), `mysql` and `sqlite` turn on sqlx's drivers and, with `macros`, the macro's engine and client for each, so a crate builds only its database's (SQLite on sqlx 0.9 alone); `macros` (a default) `reylo::sqlx::query!`, `#[reylo::sqlx::sql]`, and `#[reylo::reflect]`, without which a crate compiling modules generated separately by `reylo generate:rust-sqlx` skips building the analysis engine and its compile-time database clients (a `build.rs` using `reylo-build` still compiles the engine as a build dependency); `migrate` (a default) `reylo::migrate!()`, which reads the project file and none of the databases; `jiff`, `time`, and `chrono` the Rust types of dates (jiff's where it is on, then chrono's, then time's; jiff's values are read and bound as time's, so `jiff` enables time's codecs internally as `_time`, `rust/reylo/src/jiff_codec.rs`), and `uuid`, `rust_decimal`, and `bigdecimal` those of uuids and decimals, each with its serde support; `ipnetwork` or `ipnet` (ipnetwork's where both are on, as sqlx prefers it), `mac_address` and `bit-vec` those of `inet` and `cidr`, `macaddr`, and `bit` and `varbit`, with serde support for ipnet's and mac_address's, the two whose version is the same on both sqlx versions, and a cidr parameter declared a cidr (`rust/reylo/src/network.rs`), since the server zeroes the host bits of an inet cast to one; and `pgvector` pgvector's `vector` and `halfvec` as the crate's own `pgvector::Vector` and `pgvector::HalfVector`, of whatever version from 0.4 on it depends on, read and bound through reylo's own codec (`rust/reylo/src/vector.rs`) on the sqlx the queries run on, so reylo depends on no version of the `pgvector` crate. On sqlx 0.8 the crate turns on sqlx's own `json`, `chrono`, `time` (for `jiff` too), and `uuid`, which reylo leaves alone there, since each names sqlx 0.8's SQLite driver |
| `reylo-build` | A statement's analysis as its module's items, which the macro expands to; the analysis itself, from the database or `reylo/.cache/` (`analyze`); the generator `reylo generate:rust-sqlx`, `reylo generate:rust-tokio-postgres`, `reylo generate:rust-tiberius` and `reylo generate:rust-clickhouse` run, which writes the modules to files (`generate`); and that generator for a build script: `reylo_build::rust_sqlx().input("src/queries").run()` writes every module into one file in `OUT_DIR`, and `rust_tokio_postgres()`, `rust_tiberius()` and `rust_clickhouse()` do for the other drivers. Its public API is those four and the builder each returns, and every other item is `#[doc(hidden)]`. Its default features, `generate` and `postgres`, are a build script's; `mysql`, `sqlite`, `sqlserver` and `clickhouse` add those databases |
| `demo-reylo` | Statements on Postgres: a left join, `count(*)`, `coalesce`, a key lookup, built JSON, an array, an enum, a timestamptz, a uuid, a numeric and an interval; an enum parameter, an array parameter; the geometric types, hstore, `void`, pgvector's `vector` and `halfvec`, `inet`, `cidr` (a parameter with host bits refused), `macaddr`, `bit` and `varbit`; rows held in a struct of the crate's own and serialized; a write; a CHECK-listed column; the crate's own enum for a column and a parameter, and its struct as a whole row with a `reflect` enum; `.cast()`, from a list the statement names into a column's longer list and into a Postgres enum type too, and between two enums of a column a `CHECK` lists 200 values for; `.stream()` and `SQL` |
| `demo-mysql` | The statements on MySQL, with an unsigned BIGINT, a BOOLEAN, an ENUM (a column and a parameter, one cast to the other), a TIMESTAMP, a DATE, a TIME, a DECIMAL, a YEAR, a BIT, a BLOB and two writes |
| `demo-tokio-postgres` | Queries on tokio-postgres: each row count, on a client, a transaction, and a pool's client; a value of every type written and read back, against the server's own text of it; row values by their fields' names; an enum column in more rows than the driver's buffers hold; the order queries joined on one client reach the server in; the docs' snippets, its migrations among them; and, with sqlx on too, a query on each |
| `demo-tiberius` | Queries on tiberius: a value of each type read and bound, one no column holds finding no row, a cast that cuts a time and refuses a decimal, a write in a transaction, a server's error by its number, a stream, and a `for json` subquery |
| `demo-clickhouse` | Queries on the clickhouse crate: a value of each type read, and written back in a named tuple, a map and a point, a time cut to its type's digits, values its type can't hold refused by name, a server's error, and a stream of 100,000 rows |
| `demo-jiff` | Dates and times as jiff's types: on Postgres a date, a time, a timestamp, a timestamptz, a timetz, a tstzrange, an interval, and a date array read and bound, a `::rows(…)` insert, and infinity, the year 10000, and an interval of a month less a day refused; on MySQL a DATE, a DATETIME, and a TIMESTAMP read, bound, and inserted, and a TIME read and bound |
| `demo-sqlite` | The statements on SQLite, from `demo.db`, with a boolean, a 64-bit integer, a blob, dates and times read as jiff's types, one that holds a number refused, and two writes; and one crate on two databases, a folder's own `.reylo.yaml` naming the second |
| `demo-docs` | Every Rust snippet of the docs site, as the pages write it, with the types the pages name written out, and `reylo::migrate!()` run on a database of its own with the demo's `reylo/migrations` |
| `demo-codegen` | The file of modules `reylo generate:rust-sqlx` writes from a directory of `.sql` files, and the one `reylo-build` writes from `build.rs`, with ipnet's type for `inet` and `cidr` as the crate's features pick |

## The drivers

`reylo-build` writes one module for each, but for how a column is read, a parameter bound, and a statement run (`rust/reylo-build/src/tokio_postgres.rs`, `tiberius.rs` and `clickhouse.rs`). A Postgres value's bytes are the same on each, so one set of codecs reads and writes them (`PgBinary` and `PgWrite`, `rust/reylo/src/pg_binary.rs`). A type sqlx has a codec for keeps sqlx's there, and on tokio-postgres takes Reylo's own type of the same name (`rust/reylo/src/pg_types.rs`).

On tokio-postgres a query is sent whole the first time it is polled, unprepared, with each parameter's type declared (`rust/reylo/src/tokio_pg.rs`). One with a column of a type the driver must look up, as an enum, is prepared first, since the driver looks it up while the rows arrive and never returns where they outgrow its buffers (rust-postgres/rust-postgres#1420). Each column is held to the type it was typed with before it is read.

On tiberius a query calls `sp_executesql` itself (`rust/reylo/src/tds.rs`). The driver declares each parameter as the type of its Rust value, text as `nvarchar(4000)`, and SQL Server compares a `varchar` column with one by converting every row. So a query declares each as the type the analysis read (`Types::declared`), or as one that holds the value where that type would round or cut it.

On ClickHouse a query reads the result's bytes itself (`rust/reylo/src/ch.rs`). A result names each column's type before its rows, so a column whose type changed since the query was typed is an error before a row is read. A parameter goes as text, which ClickHouse cuts or wraps to its type with no error, so each value is held to its type first.

## How a column gets its Rust type

The engine describes each parameter and column in the type descriptor format (`spec/`). The macro reads the kind and the fields it requires (an integer's width and sign, a float's widths), and the database's label for the type where a client's convention reads it, as the TypeScript loader does: a SQLite column declared BOOLEAN is a `bool`, and MySQL's `tinyint(1)` too. A column that may be null is an `Option`, and an array column whose elements may be NULL a `Vec<Option<T>>`. An array parameter is a `Vec<T>`: a NULL element in `<> all(…)` would match no row, so none can be bound.

A column is read by its name, since `select *` returns a table's columns in the table's own order, which can differ from one database to another (`places` in `rust/reylo/src/lib.rs`). A name the row lacks, or has twice, is an error. Postgres takes and gives a row value's fields by position alone (`select c from contacts c`), so one it gives is read by the names the driver has for its type's fields, at any depth (`rust/reylo/src/row_order.rs`), and a type without one of them is an error that shows both. The engine refuses a parameter that is one, and a member of a `::row` (`:input::row(contact contacts)`) goes as JSON, by name. An unnamed row value (`select s from (select * from contacts) s`) isn't matched, since Postgres names none of its fields. sqlx keeps a type's fields and, on SQLite, a statement's columns for as long as a connection is open, so one that has read a table before it is rebuilt or altered goes by the old ones.

Every read is exact or an error, never another value. A MySQL `TINYINT(1)` and a SQLite column declared BOOLEAN can hold 5, which sqlx reads as `true`, so each is read through `reylo::Exact`, which takes 0 and 1 alone. A Postgres `numeric` read as a `rust_decimal::Decimal` and MySQL text of any collation go through `reylo::Exact` too, which on sqlx 0.8 refuses a numeric past a Decimal's range, where sqlx's own decoder panics, and reads text with a binary collation, which its `String` refuses. Postgres `date`, `timestamp`, and `timestamptz` allow infinity and years outside chrono, time, and jiff, while `time` allows `24:00:00`. The sqlx decoders panic on the first two and fold `24:00:00` to `00:00:00`. The macro decodes those columns through `reylo::Exact`, which refuses such a value with an error naming the column, as sqlx already refuses a `numeric`'s NaN. A SQLite column declared a date or a time is read through it as well, from text in a form SQLite's own date functions read, in one reader for every crate: SQLite stores any value there, and a number may count seconds, milliseconds or days. Where no Rust type holds a column's values (a decimal inside a JSON column's JSON Schema, which serde reads as an `f64`; a SQLite column declared NUMERIC; a value of no known type), the expansion fails at the statement and says how to cast it.

## Running the demos

Cargo builds one `reylo-macros` with the features every crate in the build turns on. Where that is two libraries for one kind of value, the project file's `rust.codecs` picks one. Else the macros read the calling crate's own manifest with `cargo metadata --no-deps` and use the one it turns on (`rust/reylo-build/src/packages.rs`). The manifest can't settle it where an optional feature of the crate's own, or a target's dependency table, turns on another, or where cargo can't read it. Then the order above decides among all that are on.

Each demo's statements are typed against its database as it compiles, so a build of the workspace leaves the demos out: each builds only with its `live` feature. `.github/scripts/rust-demos.sh` makes each demo's database from its `schema.sql`, on a throwaway Postgres and MySQL 8.4 (any ports but 5432 and 3306), and builds and runs every demo, as CI does:

```sh
REYLO_TEST_PG=postgres://postgres@127.0.0.1:25432/postgres REYLO_TEST_MYSQL=mysql://root@127.0.0.1:23306 .github/scripts/rust-demos.sh
```

The scheme of `DATABASE_URL` names the database: `postgres://` or `postgresql://`, `mysql://`, else `sqlite:` or `file:` with a path relative to the crate.

One demo, with its own database:

```sh
DATABASE_URL=postgres://postgres@127.0.0.1:25432/rust_demo cargo run -p demo-reylo --features live
```

Where no URL is set, the macro reads the statement's newest cached entry in `reylo/.cache/`, and a cached error only if no database accepted the statement. Where a Postgres or MySQL URL cannot connect, it reads only entries cached for that same server. A missing SQLite file checks its own entry first, then falls back to the newest entry from another path. A reachable database reuses cache entries matching its live schema fingerprint. When a statement fails live analysis, the build errors instead of falling back to an unverified cache. Exporting `REYLO_OFFLINE` or `SQLX_OFFLINE` as 1 or true (never `.env`) forces no-URL cache reads and skips `direct_url`. A non-empty Reylo value wins, and URL flags or dry runs ignore offline mode. Cargo watches both variables for macros and build scripts, not cache files, while the CLI rereads them each run. Clean the affected package or use a fresh target when cached query files change offline. If `REYLO_REQUIRE_LIVE=1` also applies without an override, the check fails before URL lookup.

Cargo can reuse old types after changing `DATABASE_URL`, `.env` or `REYLO_CONFIG`. The same holds for changing the schema by hand, and for editing a project file with a database URL written in it. Clean the affected package with the same profile, `--target` and `--target-dir`. Match any `build.build-dir` or `CARGO_BUILD_BUILD_DIR` setting too. Then rebuild with the same features:

```sh
cargo clean -p my-app && cargo check -p my-app
```

A crate using the macros recompiles when `reylo/schema.sql`, `reylo/reylo.lock` or `.reylo.yaml` changes. Cargo is told of a file by including it, so a project file that writes any part of a database URL itself, which may be a password, isn't watched. Any other's text is included in a function nothing calls, which rustc writes to no output (`rust/demo-sqlite/refresh.sh` searches for it).

Builds with Reylo 0.11.1 or earlier may have left credentials in Cargo fingerprints or incremental caches. After upgrading, run a full `cargo clean` once for each affected build and target directory. Invalidate old CI build caches. Rotate credentials if anyone outside the intended audience had access to those artifacts or caches.
