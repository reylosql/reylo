# Usage with Rust

> Typed SQL in Rust. Compile-time macros infer each query's types from your live database and run it on sqlx, tokio-postgres, tiberius, or clickhouse.

Reylo types each SQL statement from your live database at compile time and runs it on sqlx, tokio-postgres, tiberius, or clickhouse.

**sqlx**:

```rust
let id: i32 = 1;
let user = reylo::query!("select name from users where id = $1", id)
    .run(&pool)
    .await?;
```

**tokio-postgres**:

```rust
let id: i32 = 1;
let user = reylo::query!("select name from users where id = $1", id)
    .run(&client)
    .await?;
```

**tiberius**:

```rust
let id: i32 = 1;
let user = reylo::query!("select name from users where id = @id")
    .run(&mut client)
    .await?;
```

**clickhouse**:

```rust
let id: u64 = 1;
let user = reylo::query!("select name from users where id = {id:UInt64} limit 1")
    .run(&client)
    .await?;
```

To name the row type, add methods, or reuse a query, attach `#[reylo::sql]` to a module:

```rust
#[reylo::sql("select id, name, email from users where id = :id::int")]
pub mod get_user {}

// user: Option<get_user::Row>
let user = get_user::Query { id: 1 }.run(&pool).await?;
```

Both macros type a query the same way at compile time, and share one offline cache. Pass `.run()` your sqlx pool, connection, or transaction. On tokio-postgres, pass a [client or transaction](https://reylo.dev/docs/rust#tokio-postgres), and on [tiberius](https://reylo.dev/docs/rust#tiberius) and [clickhouse](https://reylo.dev/docs/rust#clickhouse), a client.

If you already use sqlx's macros, [Reylo vs. sqlx](https://reylo.dev/docs/sqlx) compares the two and shows how to move.

## Setup

To use Reylo in Rust, you'll need:

- **sqlx 0.9.1 or later**, with its Tokio runtime and your database's driver. Postgres and MySQL also work on sqlx 0.8. SQLite needs 0.9.1 or later. Or, on Postgres, **tokio-postgres 0.7.17 or later**. SQL Server needs **tiberius 0.13**, and ClickHouse **clickhouse 0.15.3 or later**.
- **A running dev database.** Reylo reads your current schema from it each time the crate compiles:
  - **Postgres** 14 to 19
  - **MySQL** 8.0.38 or later
  - **SQL Server** 2019 or later, and Azure SQL
  - **ClickHouse** 25.11 or later
  - **SQLite**

### Install

Add Reylo and your driver to `Cargo.toml`:

**sqlx**:

```sh
cargo add reylo --features jiff,uuid
cargo add sqlx@0.9 --features runtime-tokio,postgres
```

**tokio-postgres**:

```sh
cargo add reylo --no-default-features --features tokio_postgres_0_7,macros,migrate,jiff,uuid
cargo add tokio-postgres@0.7
```

**tiberius**:

```sh
cargo add reylo --no-default-features --features tiberius_0_13,macros,migrate,jiff,uuid
cargo add tiberius@0.13 --no-default-features --features tds73,rustls
```

**clickhouse**:

```sh
cargo add reylo --no-default-features --features clickhouse_0_15,macros,jiff,uuid,rust_decimal
cargo add clickhouse@0.15
```

Reylo's features choose the driver, the database, and the Rust types the macros write:

`Cargo.toml · dependencies.reylo`:

```toml
features = [
  "sqlx_0_9",      # the default; or "sqlx_0_8"
  "tokio_postgres_0_7",  # Postgres on tokio-postgres; turn the default features off to leave sqlx out
  "tiberius_0_13",       # SQL Server on tiberius, with the default features off
  "clickhouse_0_15",     # ClickHouse on the clickhouse crate, with the default features off
  "postgres",      # the default; or "mysql" or "sqlite"
  "jiff",          # dates and times as jiff's types; or "chrono" or "time"
  "uuid",          # uuid as uuid::Uuid
  "rust_decimal",  # numeric as rust_decimal::Decimal; or "bigdecimal"
  "ipnetwork",     # inet and cidr as ipnetwork::IpNetwork; or "ipnet"
  "mac_address",   # macaddr as mac_address::MacAddress
  "bit-vec",       # bit and varbit as bit_vec::BitVec
  "pgvector",      # pgvector's vector as your pgvector crate's Vector, 0.4 or later,
                   # and halfvec as its HalfVector, with that crate's "halfvec" feature
  "macros",        # the default; reylo::query!, #[reylo::sql], and #[reylo::reflect]
  "migrate",       # the default; reylo::migrate!(), which runs your migrations
]
```

If a statement reads a type whose feature is off, it fails to compile, and the error says which feature to turn on. On sqlx, a Postgres multirange column or parameter fails to compile too. Cast it with `::text`, or read it as `array(select unnest(col))`. Reylo's crates need Rust 1.94 or later, the oldest sqlx 0.9 builds on.

If your crate's `Cargo.toml` turns on several date features, macros and codegen pick `jiff` first, then `chrono`, then `time`. Other crates in the workspace don't change that, unless your crate has an optional feature that turns on another one. To pick one yourself, set [`rust.codecs`](https://reylo.dev/docs/configuration#rustcodecs) in `.reylo.yaml`:

`.reylo.yaml`:

```yaml
rust:
  codecs:
    dates: chrono
```

To name a type like `jiff::Timestamp` or `uuid::Uuid` yourself, add its crate:

```sh
cargo add jiff@1 uuid@1
```

On sqlx 0.8, turn off Reylo's default features and turn on `sqlx_0_8`:

```sh
cargo add sqlx@0.8 --features runtime-tokio,postgres,time
cargo add reylo --no-default-features --features sqlx_0_8,postgres,macros,migrate,jiff
```

If you turn off default features, add `macros` to use `reylo::query!`, `#[reylo::sql]`, or `#[reylo::reflect]`. You need it on sqlx 0.8 too, even with `migrate` on. Reylo 0.13.0 doesn't have the `macros` feature.

Extra rules on sqlx 0.8:

- Enable sqlx's `time` feature when using Reylo's `time` or `jiff`.
- Enable sqlx's `chrono` or `uuid` feature when you use them (`json` is on by default).
- Cast MySQL 9 `VECTOR` values to `binary`, since native support needs sqlx 0.9.

### Database

Reylo reads your dev database's URL from the `DATABASE_URL` environment variable, or from a `.env` file beside the crate's `Cargo.toml`. In a workspace, that's the member's own, not the workspace root's:

`.env`:

```sh
# or mysql://… or sqlite:./path/to/your.db, etc
DATABASE_URL=postgres://postgres@localhost:5432/app
```

The URL's scheme names the database: `postgres://`, `mysql://`, `sqlserver://`, or `sqlite:`. A SQLite path is relative to `.reylo.yaml`, or to the crate if there isn't one. A crate can read [several databases](https://reylo.dev/docs/configuration#multiple-databases), each from its own folder in `src/`.

Cargo can reuse old types after you change `DATABASE_URL`, `.env`, or `REYLO_CONFIG`. After you switch databases or change the schema by hand, clean the affected package:

```sh
cargo clean -p my-app && cargo check -p my-app
```

Use the same profile, target, and target directory for both commands. Match any `build.build-dir` or `CARGO_BUILD_BUILD_DIR` setting, and rebuild with the original features:

```sh
cargo clean -p my-app --release && cargo build -p my-app --release
```

Editing `.reylo.yaml`, `reylo/schema.sql`, or `reylo/reylo.lock` recompiles a crate that uses Reylo's macros. After you create one of them, clean the package once.

Cargo doesn't watch a `.reylo.yaml` with a database URL written anywhere in it, even in a comment, since the URL can hold a password. Read the whole URL from a variable instead:

`.reylo.yaml`:

```yaml
direct_url: ${DEV_DATABASE_URL}
```

Builds with Reylo 0.11.1 or earlier may have left credentials in Cargo fingerprints or incremental caches. After you upgrade, run a full `cargo clean` once for each affected build and target directory. Clear old CI build caches too. If anyone who shouldn't have the credentials could read those builds or caches, rotate the credentials.

### Command line

The `reylo` command runs your migrations and writes modules to files. Install it once:

```sh
cargo binstall reylo-cli
```

The [CLI](https://reylo.dev/docs/reylo/cli) page has other ways to install it: Homebrew, Scoop, mise, and shell scripts. In a Rust project, `reylo` runs the version your `Cargo.lock` pins for the `reylo` crate. It downloads a missing version once, and checks it against the release's checksums.

**Run it through cargo, with nothing installed**

Add a package to your workspace that runs it:

`tools/Cargo.toml`:

```toml
[package]
name = "tools"
version = "0.0.0"
edition = "2021"
publish = false

[dependencies]
reylo-cli = "0.14"
```

`tools/src/main.rs`:

```rust
fn main() {
    reylo_cli::main()
}
```

`.cargo/config.toml`:

```toml
[alias]
reylo = "run -q -p tools --"
```

Then `cargo reylo` runs it, as in `cargo reylo db push`. The first run compiles the CLI in your project, beside the attribute's own copy of the engine.

### Editor

The attribute expands inside rust-analyzer with no extra setup. You get autocomplete and hover types for `Query` and `Row`.

A statement the database refuses is underlined at its string, with the database's own error:

```text
column "nme" does not exist (42703)
```

## Inline queries

Pass positional arguments, or bind a named parameter to a local variable or an explicit expression:

```rust
let id: i32 = 1;

let user = reylo::query!("select name from users where id = $1", id)
    .run(&pool).await?;
let same = reylo::query!("select name from users where id = :id")
    .run(&pool).await?;
let other = reylo::query!("select name from users where id = :id", id = id + 1)
    .run(&pool).await?;
```

- **SQL literal only.** The first argument must be a string literal. Values are bound, not interpolated.
- **One placeholder style.** Use `$1` on Postgres, `?` on MySQL and SQLite, or `?1` on SQLite. All three accept `:name`. Don't mix positional and named parameters or leave gaps in the numbering.
- **Arguments by value.** Text parameters take `&str`. Owned arguments move into the query.
- **Enum parameters.** An inline `query!` can't name its own enum, but `#[reylo::sql]` with declared `Params` can. Import `reylo::Enum`. Then pass `kind.cast()` for an enum parameter, or `kind.label()` for text.
- **Results.** Calling `.run()` returns `Row`, `Option<Row>`, `Vec<Row>`, or a `u64` count of affected rows. A query that returns many rows also has `.stream(&pool)`.
- **Local row types.** Each `reylo::query!` defines its own row type. Use `#[reylo::sql]` to return a named `Row` from a function, supply custom types, or add an `impl` block.
- **Structured inputs.** A parameter that's a `::row(…)` or `::rows(…)`, or a typed JSON object, needs `#[reylo::sql]`. A `query!` call can't name its generated type.

## Named modules

The `#[reylo::sql]` attribute takes named parameters only and fills the module with the statement's types.

```rust
#[reylo::sql("select id, name, email from users where id = :id::int")]
pub mod get_user {
    // written by the attribute:

    // the parameters
    pub struct Query { pub id: i32 }
    // one row of the result
    pub struct Row { pub id: i32, pub name: String, pub email: Option<String> }
    // the statement, with the database's own placeholders
    pub const SQL: &str = "…";

    // and an enum for each database enum it reads or binds,
    // and a struct for each JSON object it builds
}
```

### Parameters

Each `:name` in the statement is a field of `Query`.

A parameter's type comes from its cast, or from where the statement uses it. It can appear more than once. Reylo then takes the narrowest type that fits every use, and makes it nullable only when every use allows null. Text is a `&str`. An array is a `Vec`, with no `Option` elements. To accept null, cast to `nullable(…)`, which makes the field an `Option`:

```rust
#[reylo::sql("
    select id, title from posts
    where user_id = coalesce(:user_id::nullable(int), user_id)
    order by id
")]
pub mod posts_of {}

let everyone = posts_of::Query { user_id: None }.run(&pool).await?;
let ada_s = posts_of::Query { user_id: Some(1) }.run(&pool).await?;
```

To pass a type of your own, declare its field in `Params`. Its value converts into the parameter's type with `Into`:

```rust
#[derive(Clone)]
pub struct UserId(pub i32);

impl From<UserId> for i32 {
    fn from(id: UserId) -> i32 { id.0 }
}

#[reylo::sql("select id, title from posts where user_id = :user_id::int order by id")]
pub mod posts_by {
    pub struct Params { pub user_id: crate::UserId }
}

let ada_s = posts_by::Query { user_id: UserId(1) }.run(&pool).await?;
```

For a text or text-array parameter, a `#[reylo::reflect]` enum or a query's enum binds its label, unless it already converts into `String`:

```rust
#[reylo::reflect("posts.status")]
pub enum Publication {} // filled in: Draft, Published

#[reylo::sql("select id from posts where status = :status order by id")]
pub mod posts_by_publication {
    pub struct Params { pub status: crate::Publication }
}

let published = posts_by_publication::Query { status: Publication::Published }.run(&pool).await?;
```

A type that doesn't convert fails to compile, and the error names the parameter. A JSON parameter takes any value serde writes. So does a `::row` or a `::rows`, as long as the column list names each of its fields.

A member holds only what its type does. A decimal finer than `numeric(12,2)` or a text longer than `varchar(40)` is an error, and a time finer than `timestamptz(3)` is cut.

A parameter can't be a Postgres row value, such as `:user::users`, since Postgres reads its fields by position. Take it in a `::row`, which matches them by name:

```sql
select input.owner from :input::row(owner users) as input
```

### Results

What `.run()` returns follows the statement's cardinality:

| Rows | `.run()` returns |
| --- | --- |
| Exactly one, as `select count(*) from users` | `Row` |
| At most one, as a lookup by a unique key | `Option<Row>` |
| Any number | `Vec<Row>` |
| None: a write with no `returning` | `u64`, the number of rows it changed |

Each column of `Row` has its [Rust type](https://reylo.dev/docs/typescript/primitives), in an `Option` if it may be null. A column's comment in the database becomes the field's doc comment. The struct derives `Debug` and `Clone`. It also derives `PartialEq` and serde's `Serialize` if every field's type has them. A second row where the cardinality allows one is an error, `reylo::UnexpectedRow`.

To read rows into a struct of your own, name it `Row` in the module. Each field takes its column through `Into`. An enum field uses `.cast()`, so its enum needs `#[reylo::reflect]` ([Enums](https://reylo.dev/docs/rust#enums)):

```rust
#[reylo::reflect("public.user_role")]
pub enum UserRole {} // filled in: Admin, Member

pub struct Member { pub id: i32, pub name: String, pub role: UserRole }

#[reylo::sql("select id, name, role from users where id = :id::int")]
pub mod find_member {
    pub use crate::Member as Row;
}
```

If a column can't convert into its field with `Into`, it fails to compile, and the error names the column. Enum casts report their own error. For a nullable column, use an `Option` field, or make it non-null in SQL with `coalesce` or `where … is not null`.

A `Uuid` field also reads a column of bytes or text, with Reylo's `uuid` feature on:

```rust
#[reylo::sql("select id, user_name from sessions where id = :id")]
pub mod get_session {
    pub struct Params { pub id: uuid::Uuid }
    pub struct Row { pub id: uuid::Uuid } // a bytea, BINARY(16), or CHAR(36) column
}
```

A value that isn't a UUID is an error that names the column and the query. An `i32` field for a `bigint` column still doesn't compile.

In `Params`, a `Uuid` for a text column is sent in lowercase with hyphens. Store the column that way too, or the query can miss the row.

To add a method to the row, implement it inside the module, which sees the items of the one around it:

```rust
#[reylo::sql("select id, name, email from users where id = :id::int")]
pub mod get_contact {
    impl Row {
        pub fn label(&self) -> &str {
            self.email.as_deref().unwrap_or(&self.name)
        }
    }
}
```

### Transactions

To run a query in a transaction, pass `.run()` the connection it holds:

```rust
let mut tx = pool.begin().await?;
let user = get_user::Query { id: 1 }.run(&mut *tx).await?;
tx.commit().await?;
```

### Streams

To read the rows one at a time as they arrive, call `.stream()` on a query that returns any number of them:

```rust
use futures_util::TryStreamExt;

#[reylo::sql("select id, title from posts where user_id = :user_id::int order by id")]
pub mod posts_by_user {}

let mut posts = posts_by_user::Query { user_id: 1 }.stream(&pool);
while let Some(post) = posts.try_next().await? {
    println!("{}", post.title);
}
```

### Dynamic queries (preview)

To filter, sort, or page a list as it runs, start it with its module's `query!`. Leave any final `order by` or `limit` out of the statement, and add it with `order_by!` or `.limit()`:

```rust
#[reylo::sql("
    select id, title, status, published_at from posts
    where user_id = :user_id
")]
pub mod posts {}

let mut posts = posts::query!(user_id = 3);
if let Some(term) = term {
    posts = posts::filter!("title ilike :term", term = format!("%{term}%"));
}
posts = posts::order_by!("published_at desc nulls last");

let total = posts.count().run(&pool).await?;
let rows = posts.limit(20).offset(40).run(&pool).await?;
```

Each macro starts from the variable named after its module, here `posts`, and returns a new query. To start from another, pass it first:

```rust
let drafts = posts::filter!("published_at is null");
let untitled = posts::filter!(drafts, "title = ''");
let everything = posts.run(&pool).await?; // still unfiltered
```

Write filters and sorts in your database's own SQL, over the columns the query returns. On MySQL, SQLite, and SQL Server, that means `like` in place of `ilike`.

The database checks each one as your crate compiles:

```text
error: column "titel" does not exist (42703)
       a clause of posts reads the columns it returns: id, title, status, published_at
  --> src/main.rs:9:28
   |
 9 |     posts = posts::filter!("titel ilike :term", term = term);
   |                            ^^^^^^^^^^^^^^^^^^^
```

Filters are joined with `and`, and sorts apply in order. To let a request choose a sort, write each one out:

```rust
posts = match sort {
    Sort::Title => posts::order_by!("title"),
    Sort::Newest => posts::order_by!("id desc"),
};
```

Values are bound as parameters. As in `reylo::query!`, `:ids` takes the local `ids` or the value you pass:

```rust
posts = posts::filter!("id = any(:ids)", ids = vec![1, 2, 3]);
```

In a subquery, the module's name stands for the row being filtered:

```rust
posts = posts::filter!("exists (select 1 from comments where post_id = posts.id)");
```

To filter by an enum, pass the module's own:

```rust
posts = posts::filter!("status = :status", status = posts::Status::Draft);
```

Your statement runs unchanged inside another one, so the database still uses your indexes. Call `.sql()` to see it:

```sql
select * from (
  select id, title, status, published_at from posts
  where user_id = $1
) "posts"
where (title ilike $2)
order by published_at desc nulls last
limit $3 offset $4
```

To pass a query to a function, name its type with the module's `List`:

```rust
fn published(posts: &posts::List) -> posts::List {
    posts::filter!("published_at is not null")
}
```

Page numbers and counts are `u64`. To read the rows as they arrive, call `.stream(&pool)` in place of `.run(&pool)`.

Rules for a query you filter:

- **Lists only.** It returns any number of rows, and writes and locks none.
- **Filters run last.** They see the rows the statement returns, after its `group by`, `distinct` and window functions.
- **Unique column names.** Give two columns of one name an `as`.
- **Counts before pages.** Call `.count()` before `.limit()` or `.offset()`. A page's count is an error.
- **ClickHouse values.** Write each one's type, as in `"title ilike {term:String}"`.
- **Methods in the module.** Call `reylo::query!` there by its full path. A bare `query!` leaves the module without its own.
- **Module names.** Don't name a module after your crate or a dependency, or Rust calls its macros ambiguous.
- **One crate.** The macros work only in the crate that holds the module. Other crates can take its `List` and call its methods.

### Enums

Each database enum a statement reads or binds is an enum in its module.

Its variants are its values in PascalCase. Call `.label()` to get a value as the database stores it:

```rust
#[reylo::sql("select id, name from users where role = :role order by id")]
pub mod users_by_role {}

let admins = users_by_role::Query { role: users_by_role::UserRole::Admin }.run(&pool).await?;
let label = users_by_role::UserRole::Admin.label(); // "admin"
```

A `text` column whose `CHECK` lists its values is an enum too, and so is a MySQL `ENUM`:

```rust
// posts.status text not null check (status in ('draft', 'published'))
#[reylo::sql("select id, status from posts order by id")]
pub mod post_statuses {}

let rows = post_statuses::Query.run(&pool).await?;
let status: post_statuses::Status = rows[0].status;
```

Each module holds its own enum. To pass one query's value to another, call `.cast()`. It compiles only between enums of the same database enum:

```rust
use reylo::Enum;

#[reylo::sql("select id, role from users where id = :id::int")]
pub mod get_role {}

let ada = get_role::Query { id: 1 }.run(&pool).await?.expect("ada");
let admins = users_by_role::Query { role: ada.role.cast() }.run(&pool).await?;
```

A list of values also casts into any enum that has each of its values:

```rust
#[reylo::sql("select id, case when published_at is not null then 'published' else 'draft' end as status from posts")]
pub mod derived_statuses {}

#[reylo::sql("update posts set status = :status where id = :id::int")]
pub mod set_status {}

for post in derived_statuses::Query.run(&pool).await? {
    set_status::Query { status: post.status.cast(), id: post.id }.run(&pool).await?;
}
```

To read a column into an enum of your own, write `Row` in the module with that field alone. The module writes the other fields, and matches your enum's variants by name:

```rust
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Role { Admin, Member }

#[reylo::sql("select id, name, role from users where id = :id::int")]
pub mod get_member {
    pub struct Row {
        pub role: crate::Role,
    }
}
```

If your enum lacks a variant, or has one the database doesn't, it fails to compile. A `Params` with some of the fields types parameters the same way.

The `#[reylo::reflect]` attribute checks an enum's variants against the database's values, or fills in an empty enum. It takes a Postgres enum type, or a column whose `CHECK` or MySQL `ENUM` lists its values, such as `#[reylo::reflect("posts.status")]`.

### Arrays

A Postgres array is a `Vec`. Each element is an `Option` where the array may hold `NULL`.

By default, reading an array of two or more dimensions fails. To read one, set [`allow_nested_arrays`](https://reylo.dev/docs/configuration#allow_nested_arrays) to `true`. Every array is then a `Vec` of `reylo::Nested`, which is a value or a list:

```rust
use reylo::Nested;

#[reylo::sql("select cells from grids where id = :id::int")]
pub mod get_grid {}

// cells: Vec<Nested<Option<i32>>>
let grid = get_grid::Query { id: 1 }.run(&pool).await?.expect("a grid");
for line in &grid.cells {
    match line {
        Nested::List(cells) => println!("{} cells", cells.len()),
        Nested::Item(cell) => println!("{cell:?}"),
    }
}
```

To pass one, turn each inner `Vec` into a list with `.into()`:

```rust
#[reylo::sql("insert into grids (cells) values (:cells::int[])")]
pub mod add_grid {}

let cells = vec![vec![1, 2].into(), vec![3, 4].into()];
add_grid::Query { cells }.run(&pool).await?;
```

An array of `json` or `jsonb` keeps one dimension, since a JSON value can be an array itself.

### JSON

A JSON object the statement builds is a struct of its fields, in sqlx's `Json`:

```rust
#[reylo::sql("
    select json_build_object('id', u.id, 'name', u.name, 'since', u.created_at) as author
    from users u where u.id = :id::int
")]
pub mod author_json {}

let row = author_json::Query { id: 1 }.run(&pool).await?.expect("ada");
// author: author_json::Author { id: i32, name: String, since: Timestamp }
let author = row.author.0;
```

A value inside has the type its column has, and is read exactly: a `numeric` keeps every digit, a `bytea` is its bytes, and a table row is the struct its column would be. One its Rust type can't hold is an error that says where it is, such as `posts[3].published_at`.

In a list, the struct for one element takes the singular name, so `posts` holds `Post` structs. If the query already has another `Post`, the element is named after the list instead, as `PostsItem`.

A few values differ from a column's:

| Inside JSON | Rust |
| --- | --- |
| A list built with `json_build_array` | a tuple, such as `(i32, String)`, or a `Vec` past 12 items |
| An object with a key no Rust field can be named after, or with none | `serde_json::Value` |
| A key several types may share, as in two branches of a `case` | the type that holds them all, else `serde_json::Value` |
| A number that may be an integer or a float, such as SQLite's `sum()` | `serde_json::Number` |
| A PostGIS or MySQL geometry | its GeoJSON, a `serde_json::Value` |
| A Postgres `regclass` and the other `reg` types | the name, a `String` |

A JSON column with a JSON Schema `CHECK` is typed by what the schema admits, in sqlx's `Json` too:

- An object becomes a struct of its properties. Unnamed keys collect into `additional_properties`.
- A key that may be left out is an `Option`. If it may be `null` too, it's an `Option<Option<T>>`: `None` is left out, and `Some(None)` is `null`. A `serde_json::Value` holds `null` itself, so it stays an `Option<Value>`.
- An integer is an `i64`, or the width its `format` names (`int32` is an `i32`). Values it can't represent, such as `1.0` or out-of-range integers, fail `.run()`.
- A `number` is an `f64`, so `9007199254740993` reads as the nearest `f64`, and `1e400` fails.
- A `number` of the `format` `decimal` fails to compile, because no Rust float holds one exactly. Cast it to text inside the JSON.

Any other JSON is a `serde_json::Value`, whose decimals `serde_json` rounds to an `f64`.

### JSON parameters

A JSON Schema in a parameter's cast types it. Before sending anything, `.run()` checks the value against it and fills in its defaults:

```rust
use sqlx::types::Json;

#[reylo::sql(r#"
    insert into clicks (point) values (:point::jsonb('{
      "type": "object",
      "properties": {
        "x": { "type": "integer", "minimum": 0 },
        "y": { "type": "integer", "minimum": 0 }
      },
      "required": ["x", "y"],
      "additionalProperties": false
    }'))
"#)]
pub mod record_click {}

let point = Json(record_click::Point { x: -1, y: 20 });
record_click::Query { point }.run(&pool).await?;
// error: the parameter point at /x must be at least 0
```

### Errors

A mistake in a statement or its parameters fails to compile, where it is.

A statement the database refuses fails at its string, with the database's own error and the line and column it points at:

```text
error: column "nme" does not exist (42703)
       at src/main.rs:2:16
 --> src/main.rs:1:14
  |
1 |   #[reylo::sql("
  |  ______________^
2 | |     select id, nme
3 | |     from users where id = :id::int
4 | | ")]
  | |_^
```

A misspelled, missing, or mistyped parameter is Rust's own error on the struct. Compiler errors call the struct by its other name, `Params`:

```text
error[E0560]: struct `Params` has no field named `user_id`
 --> src/main.rs:4:34
  |
4 |     let user = get_user::Query { user_id: 1 }.run(&pool).await?;
  |                                  ^^^^^^^ `Params` does not have this field
  |
  = note: available fields are: `id`
```

### Offline builds

Offline, the macro looks up your exact SQL in the [cached analyses](https://reylo.dev/docs/deployment#offline-builds) in `reylo/.cache/`, and prints a warning. It can't tell if your schema changed. If no entry matches, it fails. Which entries it reads depends on your URL (`direct_url` comes before `DATABASE_URL` and `.env`):

- **Reachable database:** The macro reuses a cached entry if the live schema's fingerprint matches, and analyzes the query again if not. Rejected SQL, a bad config, or a login error fails the build, with no fallback to the cache.
- **No URL set:** The macro tries Postgres, SQLite, MySQL, SQL Server, then ClickHouse, and skips dialects that aren't enabled. For each statement, it reads the newest compatible entry in the first dialect that matches. A cached error counts only if no database accepted the statement.
- **Unreachable database:** For a server's URL, the macro reads only that database's entries. If a SQLite file is missing, the macro tries that file's entry first, then the newest compatible entry.

To read only `reylo/.cache/`, export `REYLO_OFFLINE=1` or `SQLX_OFFLINE=true`. It works even when `DATABASE_URL` is reachable, so a test job with an empty database compiles offline. Both accept 1 or true in any case:

```sh
SQLX_OFFLINE=true DATABASE_URL=postgres://postgres@localhost/test cargo test
```

- **Precedence and sources:** Reylo reads both variables from the process environment only, never from `.env` files. An empty `REYLO_OFFLINE` defers to `SQLX_OFFLINE`. Any other value wins, so `REYLO_OFFLINE=false` stays online beside `SQLX_OFFLINE=true`.
- **Cache lookup:** Macros, `reylo-build`, and `reylo generate:rust-sqlx` use the no-URL lookup above, and skip `direct_url`. A missing entry fails.
- **Cargo:** For macros and build scripts, Cargo watches both variables, but not the cached query files. If cached entries change while you're offline, clean the affected package or use a fresh target directory. The CLI reads them again on each run.
- **Overrides:** With `--url`, or inside `reylo migrate deploy --dry-run`, Reylo ignores the offline variables and finds the database as usual. Offline mode with `REYLO_REQUIRE_LIVE=1` fails before it looks up a URL, unless `--url` or a dry run overrides it.

Query macros watch `reylo/schema.sql` and `reylo/reylo.lock`, if they exist. After you edit the schema by hand or change the URL, you may have to clean the package ([Database](https://reylo.dev/docs/rust#database)).

Git ignores `reylo/.cache/`. For an offline CI or container build, do one of these:

- Commit the crate's cache. Build fresh from an empty cache, against a migrated dev database. Stage only `reylo/.cache/queries/*.json` under that crate with `git add -f`, and review the files before you commit. You don't need lock files or other cache entries. Running `reylo analyze` doesn't help here, since it doesn't find inline Rust macros.
- Move inline queries into `.sql` files, generate `src/queries.rs` with [`reylo generate:rust-sqlx`](https://reylo.dev/docs/rust#codegen), and commit both.

In CI, export [`REYLO_REQUIRE_LIVE=1`](https://reylo.dev/docs/deployment#offline-builds) to fail when Reylo can't check the database:

```sh
REYLO_REQUIRE_LIVE=1 cargo check
```

Changing `REYLO_REQUIRE_LIVE` reruns Cargo macros and build scripts. Leaving it as it was doesn't make them analyze again. To check your migrations, compile fresh against a migrated database, or generate a committed `src/queries.rs` again. Compiling the committed file alone only checks that its `.sql` files haven't changed, with `include_str!`. It never checks the database.

## tokio-postgres (preview)

In a crate that depends on tokio-postgres, the same macros run on it:

```rust
use reylo::{query, sql};

#[sql("select id, name, email from users where id = :id")]
pub mod get_user {}

let user = get_user::Query { id: 1 }.run(&client).await?;
let posts = query!("select count(*) as n from posts").run(&client).await?.n;
```

Pass `.run()` a `Client` or a `Transaction`. Dereference a pool's client to get one:

**deadpool-postgres**:

```rust
let client = pool.get().await?;
let user = get_user::Query { id: 1 }.run(&**client).await?;
```

**bb8-postgres**:

```rust
let client = pool.get().await?;
let user = get_user::Query { id: 1 }.run(&*client).await?;
```

It fails with a `reylo::tokio_postgres::Error`, whose `Postgres` variant holds the driver's own error.

### Both drivers

A crate with both sqlx and tokio-postgres names the driver of each query:

```rust
let user = reylo::sqlx::query!("select name from users where id = :id").run(&pool).await?;
let user = reylo::tokio_postgres::query!("select name from users where id = :id").run(&client).await?;
```

Without a name, the query fails to compile, and the error says which names to use. The attribute takes them too, as `#[reylo::sqlx::sql]` and `#[reylo::tokio_postgres::sql]`. Your crate's own `Cargo.toml` decides, not the rest of the workspace. If one of its features picks the driver, name the driver too.

### Data types

Most types are the ones the macros write [for sqlx](https://reylo.dev/docs/postgres#data-types). These differ:

| SQL type | On tokio-postgres |
| --- | --- |
| `json`, `jsonb` | the struct or `serde_json::Value` itself, not in a `Json` |
| `oid`, `reg*` | `u32` |
| `hstore` | `HashMap<String, Option<String>>` |
| `ltree`, `lquery` | `String` |
| A multirange | `Vec<PgRange<T>>` |

The types sqlx has names for, such as `PgInterval` and `PgRange`, have the same names in `reylo::tokio_postgres::types`.

### Pipelining

A query sends its SQL and parameters in one message. Queries you join on one client share a round trip:

```rust
let (user, posts) = (get_user::Query { id: 1 }, posts_by_user::Query { user_id: 1 });
let (user, posts) = tokio::join!(user.run(&client), posts.run(&client));
```

A query that reads an enum or a row value is prepared first, which takes another round trip. To skip it, prepare the statement once and keep it:

```rust
use reylo::tokio_postgres::Prepared;

let statement = client.prepare(users_by_role::SQL).await?;
let admins = users_by_role::Query { role: users_by_role::UserRole::Admin }
    .run(&Prepared::new(&client, &statement))
    .await?;
```

### Migrations

To run your migrations as the app starts, turn on Reylo's `migrate` feature and pass a client:

```rust
let (mut client, connection) = tokio_postgres::connect(&url, NoTls).await?;
tokio::spawn(connection);

let ran = reylo::migrate!().run(&mut client).await?;
```

In a crate with both drivers, `reylo::migrate!()` runs on sqlx, and `reylo::tokio_postgres::migrate!()` on tokio-postgres. Connect directly, never through a transaction pooler ([Running migrations from code](https://reylo.dev/docs/migrate/usage#api)). Pass a client that isn't in a transaction.

## tiberius (preview)

SQL Server's queries run on tiberius, with the same macros:

```rust
use reylo::{query, sql};

#[sql("select id, name, email from users where id = @id")]
pub mod get_user {}

let user = get_user::Query { id: 1 }.run(&mut client).await?;
let posts = query!("select count(*) as n from posts").run(&mut client).await?.n;
```

Pass `.run()` a `tiberius::Client` over any stream. A pool's connection is one once it's dereferenced:

**bb8-tiberius**:

```rust
let mut client = pool.get().await?;
let user = get_user::Query { id: 1 }.run(&mut *client).await?;
```

It fails with a `reylo::tiberius::Error`, whose `SqlServer` variant holds the driver's own error.

tiberius sends every string as `nvarchar`, so SQL Server scans a `varchar` column to compare it. Reylo declares each parameter as the type it inferred, so the column's index is used.

### Transactions

tiberius has no transaction type. Begin and commit one on the client:

```rust
client.simple_query("begin transaction").await?.into_results().await?;
rename_user::Query { id: 1, name: "Ada" }.run(&mut client).await?;
client.simple_query("commit").await?.into_results().await?;
```

Read a stream to its end inside a transaction. If the server rolls back behind one you drop, tiberius can't use that client again.

### Batches

A statement can be a whole T-SQL batch:

```rust
#[sql("
  update users set name = @name where id = @id and version = @version;
  if @@rowcount = 0 throw 50001, 'stale', 1;
")]
pub mod rename_user {}

let renamed: u64 = rename_user::Query { id: 1, name: "Ada", version: 3 }.run(&mut client).await?;
```

When a batch returns no rows, `.run()` gives the last count SQL Server sent that isn't 0. To return another statement's, write `select @@rowcount as renamed` right after it.

Return one result set from a batch. A second is an error, such as the rows of a trigger.

### Data types

| SQL type | Rust |
| --- | --- |
| `bit` | `bool` |
| `tinyint`, `smallint`, `int`, `bigint` | `u8`, `i16`, `i32`, `i64` |
| `real`, `float` | `f32`, `f64` |
| `decimal`, `numeric`, `money`, `smallmoney` | `Decimal` |
| `char`, `varchar`, `nchar`, `nvarchar`, `text`, `ntext`, `xml` | `String` |
| `binary`, `varbinary`, `image`, `rowversion` | `Vec<u8>` |
| `uniqueidentifier` | `Uuid` |
| `date`, `time`, `datetime2` | `jiff::civil::Date`, `Time`, `DateTime` |
| `datetimeoffset` | `jiff::ZonedDateTime`, in the offset it was written in |
| A `for json` subquery | a struct, or a `Vec` of them |

Some values don't fit:

- **Characters.** A `varchar` parameter takes the characters in the database's code page. Any other is an error, such as `李` in a Latin1 database. Cast it with `@name::nvarchar(max)`.
- **Casts.** Text or bytes longer than their cast are an error, as are 6 characters in `@code::varchar(5)`.
- **Finer values.** A decimal or a time finer than its column is rounded when you write it, as SQL Server does.
- **Money.** A `money` past 549,755,813,887 is an error, because tiberius reads it as a float. Select it with `cast(x as decimal(19, 4))`.
- **CLR types.** Cast a `hierarchyid`, `geometry`, `geography`, or `sql_variant` to text in the statement.
- **Old code pages.** tiberius can't read a `varchar` in code page 437 or 850. Select it with `cast(x as nvarchar(max))`.

### Migrations

To run your migrations as the app starts, turn on Reylo's `migrate` feature and pass a client:

```rust
let ran = reylo::migrate!().run(&mut client).await?;
```

Pass a client that isn't in a transaction. A run refuses one that is. In a crate with another driver too, write `reylo::tiberius::migrate!()`.

## clickhouse (preview)

ClickHouse's queries run on the official `clickhouse` crate, with the same macros:

```rust
use reylo::{query, sql};

#[sql("select id, name, email from users where id = {id:UInt64} limit 1")]
pub mod get_user {}

let user = get_user::Query { id: 1 }.run(&client).await?;
let posts = query!("select count() as n from posts").run(&client).await?.n;
```

Pass `.run()` a `clickhouse::Client`. To change a setting for one query, pass a copy of the client:

```rust
let quick = client.clone().with_setting("max_execution_time", "5");
let stats = order_stats::Query { user: 1 }.run(&quick).await?;
```

### Writes

Each parameter takes the type written for it, and a list of tuples is a `Vec` of structs:

```rust
#[sql(
    "insert into orders (id, total, items)
     values ({id:UInt64}, {total:Decimal(12, 2)}, {items:Array(Tuple(sku String, quantity UInt32))})"
)]
pub mod add_order {}

let items = vec![add_order::Item { sku: "A1".into(), quantity: 2 }];
add_order::Query { id: 7, total: "12.50".parse()?, items }.run(&client).await?;
```

A write returns nothing, because ClickHouse doesn't say how many rows it changed.

A value its type can't hold is an error that names the parameter. ClickHouse would store another value instead:

```rust
// error: the parameter total: it keeps 2 digits after the point, so 12.505 would be rounded
```

Any other failure is a `reylo::clickhouse::Error`, whose `ClickHouse` variant holds the crate's own error.

### Data types

| SQL type | Rust |
| --- | --- |
| `Bool` | `bool` |
| `Int8` to `Int128`, `UInt8` to `UInt128` | `i8` to `i128`, `u8` to `u128` |
| `Int256`, `UInt256` | `clickhouse::types::Int256`, `UInt256` |
| `Float32`, `BFloat16`, `Float64` | `f32`, `f32`, `f64` |
| `Decimal` | `Decimal` |
| `String` | `String` |
| `FixedString(N)` | `[u8; N]` |
| `UUID` | `Uuid` |
| `IPv4`, `IPv6` | `std::net::Ipv4Addr`, `Ipv6Addr` |
| `Date`, `Date32` | `jiff::civil::Date` |
| `DateTime`, `DateTime64` | `jiff::Timestamp`, whatever the column's time zone |
| `Enum8`, `Enum16` | an enum |
| `Array(T)` | `Vec<T>` |
| `Map(K, V)` | `Vec<(K, V)>`, since a key can repeat |
| `Tuple(a T, b U)` | a struct with those fields |
| `Tuple(T, U)`, `Point` | `(T, U)`, `(f64, f64)` |
| `Variant(T, U)` | `Option` of an enum with a variant for each type |

Some values don't fit:

- **Text.** Reading a `String` that isn't UTF-8 is an error. Select it with `hex(x)` or `base64Encode(x)`.
- **Dates and times.** A `Date32` or `DateTime64` parameter takes 1900 to 2299. ClickHouse servers disagree on the rest.
- **The second before 1970.** ClickHouse misreads a time in it, unless the parameter's type names UTC, as `DateTime64(3, 'UTC')` does. Passing one to any other type is an error.
- **`Variant` parameters.** Declare the type the value has, and cast it: `{x:String}::Variant(String, UInt64)`.
- **Long parameters.** The server takes 128 KiB for each by default. Send fewer values at a time, or raise `http_max_field_value_size` on the server.

## Codegen

To write every query's module to one file instead, run:

**sqlx**:

```sh
reylo generate:rust-sqlx --out src/queries.rs
```

**tokio-postgres**:

```sh
reylo generate:rust-tokio-postgres --out src/queries.rs
```

**tiberius**:

```sh
reylo generate:rust-tiberius --out src/queries.rs
```

**clickhouse**:

```sh
reylo generate:rust-clickhouse --out src/queries.rs
```

For each `.sql` file of the crate, it writes what `#[reylo::sql]` would: `Query`, `Row`, and `.run()`, in a module named after the file. It needs the [command line](https://reylo.dev/docs/rust#command-line) installed.

```text
src/
  main.rs             mod queries;
  queries.rs          written by reylo generate:rust-sqlx
  queries/
    users/
      get_user.sql    queries::get_user
    posts/
      list_posts.sql  queries::list_posts
```

Run a query from its module:

```rust
let user = queries::get_user::Query { id: 1 }.run(&pool).await?;
```

The crate compiles the file like any other Rust, with no proc macro and no database. If all your modules come from the CLI, turn off default features to leave `macros` and its analysis engine out of the build:

```sh
cargo add reylo --no-default-features --features sqlx_0_9,postgres
```

Keep `macros` if you [filter a query](https://reylo.dev/docs/rust#dynamic-queries) at run time, since your database checks each filter as the crate compiles. Keep `migrate` only if you call `reylo::migrate!()`. A `build.rs` script that uses `reylo-build` still compiles the analysis engine, even with `macros` off.

### Inputs

Name the files or folders to read, or a glob in quotes:

```sh
reylo generate:rust-sqlx src/queries src/reports --out src/queries.rs
reylo generate:rust-sqlx 'src/**/*.sql' --out src/queries.rs
```

With no paths, it reads every `.sql` file under `src/`, from the nearest `Cargo.toml`. At a workspace root, it reads every member's.

### Names

A module is named after its file in snake_case, whatever folder the file is in. Two files with one name fail:

```terminal
$ reylo generate:rust-sqlx --out src/queries.rs
✗ src/queries/admin/get-user.sql and src/queries/users/get_user.sql are both the module get_user: rename one
```

Each Postgres enum type is declared once, in the file's `enums` module. So every query's value of it is one type:

```rust
let role: queries::enums::public::UserRole = ada.role;
let same: queries::UserRole = role; // the public schema's, also at the top
```

### CI

Generate again in CI, against its database, and fail when the file changed:

```sh
reylo generate:rust-sqlx --out src/queries.rs && git diff --exit-code
```

An edited query fails to compile until the file is written again. After you upgrade Reylo, generate it again too. The code that reads each row is in the file, so that's how you get fixes to it.

### Build scripts

To commit nothing generated, write the modules in `build.rs` instead. Add `reylo-build` as a build dependency with your database's feature:

`Cargo.toml`:

```toml
[build-dependencies]
reylo-build = "0.14"                                       # Postgres
# reylo-build = { version = "0.14", features = ["mysql"] } # or "sqlite", "sqlserver", or "clickhouse"
```

Then generate the queries in `build.rs`:

**sqlx**, `build.rs`:

```rust
fn main() {
    reylo_build::rust_sqlx()
        .input("src/queries")
        .out("queries.rs")
        .run();
}
```

**tokio-postgres**, `build.rs`:

```rust
fn main() {
    reylo_build::rust_tokio_postgres()
        .input("src/queries")
        .out("queries.rs")
        .run();
}
```

**tiberius**, `build.rs`:

```rust
fn main() {
    reylo_build::rust_tiberius()
        .input("src/queries")
        .out("queries.rs")
        .run();
}
```

**clickhouse**, `build.rs`:

```rust
fn main() {
    reylo_build::rust_clickhouse()
        .input("src/queries")
        .out("queries.rs")
        .run();
}
```

Include it as a module:

`src/main.rs`:

```rust
mod queries {
    include!(concat!(env!("OUT_DIR"), "/queries.rs"));
}
```

A build script writes one file into Cargo's `OUT_DIR`. Any build where a `.sql` file changed needs a live database.

A statement the database refuses fails the build with Cargo's own error, at its file, line, and column:

```text
error: app@0.1.0: src/queries/get_user.sql:1:12: column "nme" does not exist (42703)
error: build script logged errors
```

## Limits

What Reylo for Rust can't do yet, and what to do instead:

| Limit | Instead |
| --- | --- |
| Drivers other than sqlx, tokio-postgres, tiberius, and clickhouse | None |
| A Postgres multirange column or parameter. sqlx can't prepare one | Cast it with `::text`, or read it as `array(select unnest(col))` |
| A `NULL` inside an array parameter | Take the rows in a `::rows(…)` |
| The `\|\|` operator on MySQL. It's `OR` to the server, and joins strings on sqlx's connections | Write `or` or `concat(a, b)` |
| A decimal inside JSON that would be a `serde_json::Value`, as when it shares a key with a float or text | Cast it to text inside the JSON |

Some values have no Rust equivalent. Reading one is an error that names the column. A cast in the statement reads it, and so does a `String` in [`rust.codecs`](https://reylo.dev/docs/configuration#rustcodecs) for a decimal, date, or time:

- **Dates and times.** `infinity`, `24:00:00`, and MySQL's `0000-00-00`. Years past 9999 too, except with `chrono`.
- **Booleans.** Anything but 0 and 1 in a MySQL `TINYINT(1)` or a SQLite `BOOLEAN`.
- **Decimals.** `NaN` and `Infinity`. With `rust_decimal`, anything past 28 digits too.
- **Numbers inside JSON.** `NaN` and `Infinity`, where the key may hold an integer too.
- **Intervals with `jiff`.** One whose parts differ in sign, such as `1 mon -1 day`.
- **Ranges.** An empty range.
