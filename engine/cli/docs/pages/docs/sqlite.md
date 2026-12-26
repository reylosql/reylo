# SQLite

> How Reylo infers types from SQL queries on SQLite. Each column's type in TypeScript and Rust, null values, row counts, parameters, drivers and limits.

[Reylo](https://reylo.dev/) is an engine that infers the types of SQL queries from your live database, for TypeScript and Rust.

| | |
| --- | --- |
| SQLite versions | Reylo checks each query with its own SQLite 3.54, and again with your app's SQLite driver or `node:sqlite` ([Functions](https://reylo.dev/docs/sqlite#functions)) |
| Connection | A `sqlite:` URL in `DATABASE_URL` or [`direct_url`](https://reylo.dev/docs/configuration#direct_url). Relative paths resolve from `.reylo.yaml`, or else the nearest `package.json`, `Cargo.toml`, or `go.mod`. A query string holds [SQLite's URI options](https://sqlite.org/uri.html), such as `?immutable=1`, which the type check opens the file with, read-only whatever `mode` asks. Use `sqlite::memory:` for an in-memory database. |
| Drivers | In TypeScript, `better-sqlite3`, `node:sqlite`, `bun:sqlite`, libSQL, Turso, SQLite Wasm, sql.js, Cloudflare D1 and Durable Objects, `sqlite3`, `sqlite` and `Bun.sql`, Drizzle over one of them, Knex over `better-sqlite3` or `sqlite3`, and Effect over `@effect/sql-sqlite-*`, `@effect/sql-d1` or `@effect/sql-libsql` ([Drivers](https://reylo.dev/docs/sqlite#drivers)); in Rust, sqlx |
| Type checking | Reylo's engine reads the database file itself, so your project needs no driver for it |
| Migrations | Declarative `schema.sql` diffing, safe table rebuilds, in-memory shadows, and in-process `migrate(db)` ([SQLite migrations](https://reylo.dev/docs/migrate/sqlite)) |

```sql
-- not strict, since a STRICT table takes no BOOLEAN or BIGINT column
create table users (
  id integer primary key,
  name text not null,
  email text unique,
  nick text,
  github_id bigint,
  active boolean not null default 1,
  created_at text not null
    default (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

create table orders (
  id integer primary key,
  user_id integer not null references users (id),
  total_cents integer not null,
  placed_at text not null
    default (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
  ships_on text,
  receipt blob
) strict;

create table events (
  id integer primary key,
  kind text not null,
  payload text not null
) strict;
```

## Where types come from

Reylo types each query from SQLite's own analysis of it.

Reylo reads the schema from the database file. It [prepares](https://sqlite.org/c3ref/prepare.html) the query in its own copy of SQLite, which reports where each column and parameter comes from.

## Data types

SQLite doesn't enforce column types outside a [`STRICT` table](https://reylo.dev/docs/sqlite#declared-types-and-strict-tables). A column's declared type only sets its affinity. Reylo types each column by its declared type, in TypeScript and in Rust.

**TypeScript**

In TypeScript, `.run()` returns the same value for a type on every driver. It throws where a [driver](https://reylo.dev/docs/sqlite#drivers) would round it:

| Declared type, or expression | TypeScript | The value `.run()` returns |
| --- | --- | --- |
| `INTEGER`, `INT`, and any other type with `INT` in its name | `number` | `42` |
| `BIGINT`, `INT8`, `UNSIGNED BIG INT` | `bigint` | `9007199254740993n` |
| `REAL`, `FLOAT`, `DOUBLE` | `number` | `1.5` |
| `TEXT`, `VARCHAR`, and any type with `CHAR`, `CLOB` or `TEXT` | `string` | `"Ada"` |
| `BLOB` | `Uint8Array` | `Uint8Array.of(1, 2, 255)` |
| `BOOLEAN`, `BOOL` | `boolean` | `true` |
| A comparison, `IS NULL`, `IN`, `BETWEEN`, `LIKE`, `GLOB`, `EXISTS`, `NOT`, `AND`, `OR` | `boolean` | `false` |
| `NUMERIC`, `DECIMAL`, `DATE`, `DATETIME`, and any other name | `number \| string` | `1.5`, `"2026-10-20"` |
| No type, or `ANY` in a `STRICT` table | `unknown` | whatever was stored |
| `count(*)`, `length(…)` | `number` | `2` |
| `json_object(…)`, `json_group_array(…)` | the object or array it builds | `{ total: 1250 }` |
| `json_extract(…)`, `->`, `->>` | `unknown` | `1250` |

**Rust**

In Rust, `#[reylo::sql]` writes these types. A value of another kind than the declared type is an error when the row is read:

| Declared type, or expression | Rust |
| --- | --- |
| `INTEGER`, `INT`, and any other type with `INT` in its name | `i64` |
| `BIGINT`, `INT8`, `UNSIGNED BIG INT` | `i64` |
| `REAL`, `FLOAT`, `DOUBLE` | `f64` |
| `TEXT`, `VARCHAR`, and any type with `CHAR`, `CLOB` or `TEXT` | `String` |
| `BLOB` | `Vec<u8>` |
| `BOOLEAN`, `BOOL` | `bool` |
| A comparison, `IS NULL`, `IN`, `BETWEEN`, `LIKE`, `GLOB`, `EXISTS`, `NOT`, `AND`, `OR` | `bool` |
| `DATE` | `jiff::civil::Date`, `chrono::NaiveDate`, or `time::Date` |
| `DATETIME`, `TIMESTAMP` | `jiff::civil::DateTime`, `chrono::NaiveDateTime`, or `time::PrimitiveDateTime` |
| `TIMESTAMPTZ` | `jiff::Timestamp`, `chrono::DateTime<Utc>`, or `time::OffsetDateTime` |
| `TIME` | `jiff::civil::Time`, `chrono::NaiveTime`, or `time::Time` |
| `UUID` | `uuid::Uuid` |
| `NUMERIC`, `DECIMAL`, and any other name | a compile error asking for a cast to what the column holds, such as `cast(x as text)` |
| No type, or `ANY` in a `STRICT` table | a compile error asking for a cast |
| `count(*)`, `length(…)` | `i64` |
| `json_object(…)`, `json_group_array(…)` | sqlx's `Json` of what it builds |
| `json_extract(…)`, `->`, `->>` | a compile error asking for a cast |

In TypeScript, each example below pairs a SQL value with the value `.run()` returns for it: `select <SQL> as v` returns the row `{ v: <JavaScript> }`.

### Declared types and STRICT tables

Reylo follows [SQLite's affinity rules](https://sqlite.org/datatype3.html#determination_of_column_affinity). Outside a `STRICT` table, any column can hold any kind of value. Then `.run()` throws an error naming the column when it reads one its type doesn't allow:

`main.ts`:

```ts
import loose from "./lite_loose.sql";

const rows = await db.run(loose);
//    ^? const rows: {
//           name: string;
//           nick: string | null;
//       }[]
```

`lite_loose.sql`:

```sql
-- users is not strict: name and nick may hold a BLOB
select name, nick from users
```

How SQLite types a column:

**`STRICT` tables**

A `STRICT` table enforces its column types, so they're exact there. It can't declare `BOOLEAN`, `BIGINT`, `DATE` or `NUMERIC` columns. So a flag in one is an `INTEGER`, typed `number`.

SQLite:

```sql
select id, total_cents, receipt
from orders
```

```ts
// Params
void
// Returns
{
  id: Id<number, "main.orders.id">;
  total_cents: number;
  receipt: Uint8Array | null;
}[]
```

**Values of another kind**

Outside a `STRICT` table, a value of another kind makes `.run()` throw a `TypeError` that names the column. An example is the text `'abc'` in an `INTEGER` column. The exception is a `REAL` such as `0.5` there, which `.run()` returns as the number it is. So that column, and what's computed from it, is typed as a number. Integer arithmetic that can overflow 64 bits is typed as a number too, since SQLite returns it as a `REAL`. To read whatever the column holds, cast it:

SQLite:

```sql
select cast(nick as text) as nick
from users
```

```ts
// Params
void
// Returns
{ nick: string | null }[]
```

**`CHECK` constraints**

A `text` column whose `CHECK` limits it to a list is the union of that list. A column under `collate nocase` or `collate rtrim` stays a `string`, since its check lets `'ADMIN'` or `'admin '` in:

```sql
-- Schema
create table members (
  id integer primary key,
  role text not null check (role in ('admin', 'member'))
) strict;
```

SQLite:

```sql
select role
from members
```

```ts
// Params
void
// Returns
{ role: "admin" | "member" }[]
```

A parameter compared with it takes one of its values too. Cast it as `:role::text`, compare it by order (`role > :role`), or also use it for something else in the query, and it takes any string:

```sql
-- Schema
create table members (
  id integer primary key,
  role text not null check (role in ('admin', 'member'))
) strict;
```

SQLite:

```sql
select role
from members
where role <> :role
```

```ts
// Params
{ role: "admin" | "member" }
// Returns
{ role: "admin" | "member" }[]
```

An `integer` column limited to a list is a union of its numbers in a result. A parameter written to it is still a `number`.

```sql
-- Schema
create table tools (
  id integer primary key,
  enabled integer not null check (enabled in (0, 1))
) strict;
```

SQLite:

```sql
select id, enabled
from tools
```

```ts
// Params
void
// Returns
{ id: Id<number, "main.tools.id">; enabled: 0 | 1 }[]
```

**`typeof()` checks**

SQLite enforces a `CHECK` on `typeof()`. It gives one type to a column declared `NUMERIC`, `UUID`, `DATE`, or any other name SQLite has no type for:

```sql
-- Schema
create table payments (
  id uuid primary key not null check (typeof(id) = 'blob'),
  price numeric not null check (typeof(price) = 'integer'),
  paid_at timestamptz check (paid_at is null or typeof(paid_at) = 'text')
);
```

SQLite:

```sql
select price, paid_at
from payments
where id = :id
```

```ts
// Params
{ id: Uint8Array }
// Returns
{ price: number; paid_at: string | null } | null
```

The check refuses `NULL` too. To allow it, start the check with `paid_at is null or`.

### Integers

A column declared `BIGINT`, `INT8` or `UNSIGNED BIG INT` comes back as a JavaScript `bigint`, exact to 64 bits. Every other integer is a `number`, including `INTEGER` and `INT` columns, the rowid and `count(*)`:

`main.ts`:

```ts
import userOrders from "./lite_user_orders.sql";

const rows = await db.run(userOrders);
//    ^? const rows: {
//           id: Id<number, "main.users.id">;
//           github_id: bigint | null;
//           orders: number;
//       }[]
```

`lite_user_orders.sql`:

```sql
select u.id, u.github_id, count(o.id) as orders
from users u
left join orders o on o.user_id = u.id
group by u.id
```

How integers come back:

**What stays a `bigint`**

A `BIGINT` column stays a `bigint` through a subquery, a view, `min()`, `max()` and `coalesce()`. Here `users.github_id` holds 9007199254740993:

- `max(github_id)` → `9007199254740993n`
- `coalesce(github_id, 0)` → `9007199254740993n`
- `(select github_id from users)` → `9007199254740993n`

**What SQLite computes from it**

A value computed from a `BIGINT`, such as `github_id + 1`, is a plain integer, typed `number`. Here `users.github_id` holds 41:

- `github_id + 1` → `42`
- `sum(github_id)` → `41`

**Past what a `number` holds**

An integer written in the query past 2^53 comes back as a `bigint`. A value computed from a column past 2^53 throws an error naming its column instead of rounding. Declare the column `BIGINT`, or cast the value to text. [Some drivers](https://reylo.dev/docs/sqlite#drivers) round even a `BIGINT`. With `users.github_id` set to 9007199254740993:

- `9007199254740993` → `9007199254740993n`
- `github_id + 0` → `throws TypeError`
- `cast(9007199254740993 as text)` → `"9007199254740993"`

### IDs

In TypeScript, an unambiguous foreign key takes the ID type of its primary key:

`main.ts`:

```ts
import orders from "./lite_orders_by_user.sql";

const rows = await db.run(orders, { user: 42 });
//    ^? const rows: {
//           id: Id<number, "main.orders.id">;
//           user_id: Id<number, "main.users.id">;
//       }[]
```

`lite_orders_by_user.sql`:

```sql
select id, user_id from orders where user_id = :user
```

Reylo distinguishes single-column primary keys with integer or text affinity. Each key is named `main.table.column`. A parameter takes the key's ID type when you write it to the column or compare the two with `=`, `<>`, `in`, or `not in`.

You can pass a plain value or an ID of the right type. Composite and alternate unique keys keep plain types. So do casts, expressions, and views. Widening an ID to a plain primitive loses the distinction. To turn off the check for a project, set [`js.brand_ids`](https://reylo.dev/docs/configuration#jsbrand_ids) to `false`.

### Decimals

SQLite has no decimal type: a `NUMERIC` or `DECIMAL` column holds whatever was stored, so it's typed `number | string`. Store exact amounts as integers of the smallest unit, as `orders.total_cents` does; here it holds 1250 and 1251:

- `sum(total_cents)` → `2501`
- `avg(total_cents)` → `1250.5`

### Dates and times

SQLite has no date or time type: a date is whatever you store, typed by its column. A date in a `TEXT` column is a `string`:

`main.ts`:

```ts
import orderDates from "./lite_order_dates.sql";

const order = await db.run(orderDates, { id: 1 });
//    ^? const order: {
//           placed_at: string;
//           ships_on: string | null;
//       } | null
```

`lite_order_dates.sql`:

```sql
select placed_at, ships_on from orders where id = :id
```

How dates and times come back:

**Instants as ISO 8601 text**

Store an instant as ISO 8601 text in UTC with a `Z`, as `strftime('%Y-%m-%dT%H:%M:%fZ', 'now')` writes it. Both `Temporal.Instant.from()` and `new Date()` read it. SQLite's `current_timestamp` and `datetime()` write UTC without a zone, which looks like local time.

- `strftime('%Y-%m-%dT%H:%M:%fZ', '2026-10-20 10:00:00')` → `"2026-10-20T10:00:00.000Z"`
- `datetime('2026-10-20T10:00:00.000Z')` → `"2026-10-20 10:00:00"`

- **Columns declared `DATE`.** A column declared `DATE` or `DATETIME` has `NUMERIC` affinity. It can hold a number or text, so it's typed `number | string`. Declare it `TEXT` instead, or `INTEGER` for Unix time.

In Rust, a column declared `DATE`, `TIME`, `DATETIME`, `TIMESTAMP` or `TIMESTAMPTZ` is read as a date type. Turn on Reylo's `jiff`, `chrono` or `time` feature.

SQLite compares dates as text, so write a parameter in the form its column holds. For a column filled by `current_timestamp`, use `datetime()`:

```rust
#[reylo::sql("select id, created_at from posts where created_at < datetime(:before) order by id")]
pub mod older_posts {}

let before = jiff::Timestamp::now().to_string();
let posts = older_posts::Query { before: &before }.run(&pool).await?;
let created_at: jiff::civil::DateTime = posts[0].created_at;
```

For a column sqlx fills from a chrono `DateTime<Utc>`, such as `2026-10-20T12:00:00+00:00`, pass `.to_rfc3339()`:

```rust
#[reylo::sql("select id, run_at from jobs where run_at <= :now::timestamptz order by id")]
pub mod due_jobs {}

let now = chrono::Utc::now().to_rfc3339();
let jobs = due_jobs::Query { now: &now }.run(&pool).await?;
let run_at: chrono::DateTime<chrono::Utc> = jobs[0].run_at;
```

Don't write `datetime(:now)` there. It misses jobs that were due earlier the same day, because `T` sorts after a space.

- **Text.** Reylo reads `2026-10-20`, a space or a `T`, `12:00` with optional seconds, and `Z` or an offset. Any other text is an error.
- **Numbers.** A stored number is an error, since it may count seconds, milliseconds or days. For a column of whole Unix seconds, read `cast(created_at as integer)` and compare it with `cast(:before as integer)`.
- **Time zones.** Text with no zone in a `TIMESTAMPTZ` column is read as UTC. In a `DATETIME`, `TIMESTAMP` or `TIME` column, an offset such as `+02:00` is an error.
- **Whole seconds.** Give `datetime()` RFC 3339 text, which it cuts to the whole second. Get that text from jiff's `Timestamp` with `.to_string()`, from chrono with `.to_rfc3339()`, or from time with `.format(&Rfc3339)`.
- **Other forms.** For a column that holds ISO 8601 with a `Z`, or a mix of forms, write `datetime(created_at, 'subsec') < datetime(:before, 'subsec')`. It compares to the millisecond, and SQLite can't use an index on `created_at` there.
- **Checks.** With `check (typeof(run_at) = 'text')` on the column, `:now` needs no cast.
- **TypeScript.** The same column is `number | string` there, which holds a stored number too. No Rust type holds both.

### UUIDs

SQLite has no UUID type. A column declared `UUID` holds 16 bytes or text, and a check on `typeof()` says which:

```sql
-- Schema
create table sessions (
  id uuid primary key not null check (typeof(id) = 'blob'),
  user_name text not null
);
```

SQLite:

```sql
select id, user_name
from sessions
where id = :id
```

```ts
// Params
{ id: Uint8Array }
// Returns
{ id: Uint8Array; user_name: string } | null
```

Without the check, the column is `number | string` in TypeScript. Then `.run()` throws if it holds bytes.

SQLite 3.53 and later can add the check to a table you already have:

```sql
alter table sessions add constraint id_is_bytes check (typeof(id) = 'blob');
```

In Rust, Reylo's `uuid` feature reads the column as a `Uuid`, from its bytes or its text. With the check above, a parameter is one too:

```rust
#[reylo::sql("select id, user_name from sessions where id = :id")]
pub mod get_session {}

let id: uuid::Uuid = "019a6b2c-3d4e-7f80-9a1b-2c3d4e5f6071".parse()?;
let session = get_session::Query { id }.run(&pool).await?;
```

sqlx stores a `Uuid` as 16 bytes. How other `UUID` columns work:

- **Text.** With `check (typeof(id) = 'text')`, a parameter is a `&str`. Write it as the column does, since `'019A'` and `'019a'` don't match. Keep the hyphens: SQLite can turn text such as `'12e10'` into a number, which the check refuses.
- **No check.** A parameter needs a cast to the stored form: `cast(:id as blob)` or `cast(:id as text)`. The other form matches no rows. SQLite reports no error.
- **A cast to `uuid`.** SQLite takes `:id::uuid` as text. Leave the cast out beside a column of bytes.
- **`BLOB` and `TEXT` columns.** Declare the field: `pub struct Row { pub id: uuid::Uuid }`. It reads bytes or text from either. Do the same in `Params` for a parameter ([Results](https://reylo.dev/docs/rust#results)). sqlx writes a `Uuid` as bytes in a `TEXT` column too, so compare those with `cast(:id as blob)`.
- **Anything else.** A number, or bytes or text that aren't a UUID, is an error when the row is read.

### Truth values

SQLite has no boolean type, and a comparison returns 1 or 0. Reylo types every comparison your query makes as `boolean`, and every column declared `BOOLEAN` or `BOOL`:

`main.ts`:

```ts
import userFlags from "./lite_user_flags.sql";

const rows = await db.run(userFlags);
//    ^? const rows: {
//           id: Id<number, "main.users.id">;
//           active: boolean;
//           starts_with_a: boolean;
//       }[]
```

`lite_user_flags.sql`:

```sql
select id, active, name like 'A%' as starts_with_a from users
```

How SQLite counts a boolean:

**What counts**

Comparisons and logical operators are typed `boolean`:

```sql
= <> < > in between exists is not and or
like glob regexp match
-- and a case, coalesce, ifnull, iif or subquery of them
```

A `BOOLEAN` column stays `boolean` through a subquery or a view.

- `iif(1 = 1, 0 = 1, 1 = 1)` → `false`
- `(select active from users)` → `true`

**Values other than 0 and 1**

SQLite doesn't enforce a `BOOLEAN` column, so it can hold 2, `'yes'` or a `BLOB`. Reylo reads 0 and 1 as `false` and `true`, and throws an error naming the column for any other value. Here `users.active` holds 2:

- `active` → `throws TypeError`
- `active + 0` → `2`

### JSON

SQLite has no JSON type and no JSON Schema check, so a stored document is `TEXT`, typed `string`. JSON your query builds is typed from what you put in it, and comes back parsed:

`main.ts`:

```ts
import orderSummaries from "./lite_order_summaries.sql";

const rows = await db.run(orderSummaries);
//    ^? const rows: {
//           name: string;
//           summary: {
//               total_cents: number;
//               active: number | string;
//           };
//       }[]
```

`lite_order_summaries.sql`:

```sql
select u.name,
  json_object('total_cents', o.total_cents, 'active', u.active) as summary
from orders o
join users u on u.id = o.user_id
```

A `NULL` value is a JSON `null` under its key, since SQLite has no clause to leave the key out. Passing a duplicate key to `json_object()` is a type error.

What changes inside JSON:

**Values inside a document**

Inside JSON, a value can differ from the same value in a column. A boolean is `1` or `0`, and `-0.0` is written as `0.0` on every version. An integer past 2^53 throws an error naming its column, since `JSON.parse` rounds it. Cast it to text to read it exactly:

- `json_object('a', 1 = 1)` → `{ a: 1 }`
- `json_object('n', 0.0 * -1)` → `{ n: 0 }`
- `json_object('n', 9007199254740993)` → `throws TypeError`
- `json_object('n', cast(9007199254740993 as text))` → `{ n: "9007199254740993" }`

Before SQLite 3.53.0, a `REAL` is written with 15 significant digits. The largest double then comes back as `Infinity`. That affects `sqlite3` 6.0.1 and `@libsql/client`, which bundle SQLite 3.52.0 and 3.45.1. Both `better-sqlite3` and `node:sqlite` run SQLite 3.53 or later and keep every digit:

- `json_object('n', 0.1 + 0.2)` → `{ n: 0.3 }`

**Blobs inside built JSON**

SQLite reads a `BLOB` inside a JSON constructor as JSONB. Raw bytes like `x'01'` become `true`, `x'0c'` becomes `{}`, and other bytes write invalid JSON. Reylo refuses a `BLOB` handed to any JSON function at type check. Use `hex(col)` for raw bytes or `json(col)` for a JSONB column:

- `json_object('b', hex(x'01'))` → `{ b: "01" }`
- `json_object('b', json(jsonb('{"a":1}')))` → `{ b: { a: 1 } }`

**Through a `case`, `iif`, or `coalesce`**

A value that's always one of several built documents infers [a union of their shapes](https://reylo.dev/docs/typescript/inference?example=json-unions), and comes back parsed. That covers:

- `case`, `iif`, `coalesce`, and `ifnull`
- `min`, `max`, `lag`, and `lead`
- the arms of a `union`

Mixing in text or a stored column makes it `string`, or `unknown` inside built JSON. So does a choice of more than 64 documents.

SQLite:

```sql
select id,
  case
    when active then json_object('kind', 'active', 'email', email)
    else json_object('kind', 'inactive', 'since', created_at)
  end as profile
from users
```

```ts
// Params
void
// Returns
{
  id: Id<number, "main.users.id">;
  profile:
    | { kind: "active"; email: string | null }
    | { kind: "inactive"; since: string };
}[]
```

**Values your query writes**

Text, numbers, booleans, and `null` you write into JSON are typed as themselves. SQLite writes `true` there as `1`.

SQLite:

```sql
select json_object('kind', 'daily', 'version', 2, 'final', true, 'orders', count(*)) as report
from orders
```

```ts
// Params
void
// Returns
{
  report: {
    kind: "daily";
    version: 2;
    final: 1;
    orders: number;
  };
}
```

**Built JSON inside built JSON**

JSON you build can nest inside other JSON you build, directly or through `case`, `iif`, and `coalesce`. To nest a scalar subquery's JSON, wrap the subquery in `json(…)`. Without it, newer SQLite versions nest it as text, typed `Json`.

- `json_object('n', case when 1 then json_object('a', 1) end)` → `{ n: { a: 1 } }`
- `json_object('n', iif(0, json_object('a', 1), json_array(2)))` → `{ n: [2] }`
- `json_object('n', json((select json_object('a', 1))))` → `{ n: { a: 1 } }`

**Where it stops being JSON**

Built JSON read through a subquery's column, a view, or `lag` loses SQLite's JSON marker. Reylo types it `unknown` inside other built JSON. Wrap it in `json(…)` to nest it as JSON.

- An aggregate's JSON loses the marker too in a query with a window function. Wrap the aggregate in `json(…)` to nest it as JSON.
- A `VIRTUAL` generated column that calls a function is computed where it's read, so it may keep the marker. Inside built JSON, Reylo types it `unknown`.
- The `value` column of `json_each` and `json_tree` can keep the marker for objects and arrays, even cast to text. Inside built JSON, Reylo types it `unknown`.
- An index on a JSON expression stores its text alone. Inside built JSON, Reylo types an indexed expression `unknown`.

- `json_object('n', (select j from (select json_object('a', 1) as j)))` → `{ n: "{\"a\":1}" }`
- `json_object('n', (select json(j) from (select json_object('a', 1) as j)))` → `{ n: { a: 1 } }`

**Over no rows**

Over no rows, `json_group_array` returns `[]` and `json_group_object(k, v)` returns `{}`, never null. Its dynamic keys infer typed values.

- `(select json_group_array(id) from users where 0)` → `[]`

**Reading a document**

Values read with `json_extract`, `->` and `->>` are typed `unknown`, since they depend on the document.

- `json_extract('{"a":1}', '$.a')` → `1`
- `'{"a":"x"}' ->> '$.a'` → `"x"`

**JSON values inside built JSON**

A JSON value inside built JSON may be `null`, even read from a `not null` column. The document it holds can be JSON's `null`.

- `json_object('k', json('null'))` → `{ k: null }`

### Functions

SQLite doesn't report what a function returns, so Reylo keeps its own table of SQLite's functions. For example, `count` returns a non-null integer, and `upper` returns `NULL` only for a `NULL` argument. The table also has libSQL's [vector functions](https://reylo.dev/docs/turso#vectors) and Turso Cloud's [extensions](https://reylo.dev/docs/turso#extensions).

**Functions that answer `NULL`**

A function that can return `NULL` for non-null arguments is typed `| null`. That includes date functions on unreadable text, and math functions like `sqrt` and `ln` outside their domain. So `date(placed_at)` is `string | null`, while `date('now')` is `string`. Date functions are also `| null` with modifiers SQLite before 3.46 doesn't know, such as `%V` or `floor`.

- `date('not a date')` → `null`
- `date('2026-10-20', '+1 fortnight')` → `null`
- `sqrt(-1)` → `null`

**Values of several kinds**

A value from `coalesce`, `case` or a `union` is typed by the values it can be. It's `unknown` where one of them may be another kind, such as `json_extract(…)`.

SQLite:

```sql
select coalesce(ships_on, placed_at) as day,
  coalesce(ships_on, json_extract('{"a":1}', '$.a')) as mixed
from orders
```

```ts
// Params
void
// Returns
{ day: string; mixed: unknown | null }[]
```

**Functions missing from the table**

A built-in function missing from Reylo's table, such as `unhex`, returns `unknown`. Cast its result to type it:

SQLite:

```sql
select unhex('ff') as raw,
  cast(unhex('ff') as blob) as bytes
```

```ts
// Params
void
// Returns
{ raw: unknown | null; bytes: Uint8Array | null }
```

Your driver's SQLite may be older than Reylo's or lack extensions Reylo loads for libSQL and Turso Cloud. For example, libSQL ships SQLite 3.45.1 with no `json_pretty`, and `node:sqlite` lacks `regexp` and `generate_series`. The type check prepares each query on every SQLite driver in your `package.json`, reporting errors in that driver's words.

That includes `sql.js` and SQLite Wasm, plus packages like Prisma's adapters, Astro DB and Payload that bring a driver. When no SQLite driver is listed and your app doesn't run on Bun, Reylo checks against the `node:sqlite` of the Node running the type check. With `wrangler` and a D1 database or Durable Object, it also runs each query on Cloudflare's SQLite. D1 and Durable Objects block some functions, such as `power`. It can't check `bun:sqlite`, `Bun.sql` or `@tursodatabase/serverless`.

## Nullability

Each column can be null unless Reylo can tell it [never is](https://reylo.dev/docs?example=left-joins#inference). SQLite reports nothing about nulls, so Reylo reads the schema and its own table of functions. On SQLite:

- **Division** by a column is nullable, since dividing by zero returns `NULL`. So is a remainder by a fraction under 1, such as `x % 0.5`. The one exception is arithmetic on a `REAL` with [no answer](https://reylo.dev/docs/sqlite#limits).
- **Aggregates and bare columns.** SQLite assigns each aggregate to a specific query, even inside a nested subquery. That query has a non-empty group under `group by`, or with no `from` and no `where`. A `having` requiring a positive count of its own, like `having count(*) > 0`, ensures a non-empty group. A bare column beside an aggregate over possibly empty input is nullable, even if `not null`.
- **Non-null aggregates.** Over a non-empty group, unfiltered `min`, `max` and `group_concat` infer non-null for a non-null argument. A positive `having` count like `having count(note) > 0` also covers an unfiltered call on that stable column. That holds even when the `having` count has a `filter`. Unfiltered `sum` and `avg` additionally need a non-generated integer column of a `STRICT` table or `rowid`. Adding a `filter` to one of those calls leaves it nullable, even beside a matching `having` filter. That `filter` narrows arguments inside the call without guaranteeing a matching row.
- **Window aggregates.** In a frame guaranteed to include the current row with no `filter`, `min` and `max` follow a non-null argument. Under that same unfiltered frame, `sum` and `avg` follow a non-null, non-generated integer column of a `STRICT` table or `rowid`. Window `group_concat` stays nullable.
- **What a write returns.** A column a write sets to a non-null value isn't null in `returning`. In a write by key, neither is a column its `where` tests and it leaves alone, as in `delete from sessions where token = :token returning token`. A `before` trigger on the write turns this off.
- **Check constraints.** A column is non-null wherever a check would fail if it were null. With `check (kind <> 'service' or name is not null)`, `name` is non-null under `where kind = 'service'`. The same goes for `check ((kind = 'service') = (name is not null))`, and for `check (kind = 'circle' and radius is not null or kind = 'square' and side is not null)`. Write the kind as a literal, since Reylo doesn't know a parameter's value.
- **Case branches.** A branch of a `case` or `iif` reads its columns as `where` would on its `when`, once every earlier `when` failed. After `when note is null`, `note` is non-null in the `else`. A `case` with no `else` is non-null when its `when`s name every value a check lists for a `not null` column.
- **An aggregate's `filter (where …)`** narrows its own arguments the same way `where` narrows the select list.
- **Testing a view, subquery, or non-recursive `with` query column** narrows it only when every read returns the same value. SQLite may evaluate it again, so a test won't narrow columns calling `random()` or date/time functions. Nor does it narrow columns with a scalar subquery or a function your app registers.

To say a value is never null, write `coalesce(x, …)`. Outside the cases above, `where x is not null` works too.

## Cardinality

Reylo infers [how many rows](https://reylo.dev/docs?example=unique-keys#inference) a query returns. On SQLite:

- **`integer primary key`** is a key, and so is a unique index. A unique index on an expression isn't.
- **Partial unique indexes** count when the query includes the index's condition, such as `deleted_at is null`. The condition can test for null, or use `=`, `<>`, or `in` with strings and whole numbers.
- **An aggregate with no `group by`** returns one row, with or without a `filter`. With a `having` it returns a row or `null`.
- **An insert with `returning`** returns a row per row it inserts. An `insert … select` inserts a row per row of its `select`. It returns `null` where something can skip the row, such as `on conflict do nothing`.
- **An `update … from`** writes each row once, whatever it joins. So it returns a row or `null` where the join pins the updated table's key.
- **A fallback for a missing row** can match a second key. After `left join members m on m.team = t.id and m.id = 10`, the condition `t.id = coalesce(m.team, 1)` can find two teams, so the query returns an array. With a plain `t.id = m.team` it returns a row or `null`.
- **A key matches exactly or not at all.** It doesn't count when a `TEXT` key is compared with a number, since `'1'` and `'01'` both match. Nor does it under another collation.
- **Function calls.** A key compared with a function of fixed values finds one row, as in `where id = unhex(:value)`. One that can change between calls doesn't, like `random()` or a date function, since SQLite reads the clock again for each row. So `select distinct` over a subquery's `strftime('%f', 'now')` column returns an array. So does joining on the latest row before `datetime('now')`, or on a `coalesce` fallback for a left join whose `on` reads the clock. Add `limit 1` to the outer query to get a row or `null`. A lookup by key stays a row or `null`, as with `where token = :token and expires_at > datetime('now')`.
- **An unnamed expression** among several columns is a type error where its text isn't an identifier, as with `count(*)`: SQLite names the column by that text, and leaves the name unspecified from one release to the next. Name it with `as`.

## Parameters

SQLite binds parameters dynamically, so Reylo infers each parameter's type from the columns and operators around it.

### Placeholders

Write parameters as `:name`, `@name` or `$name`, one style per query. Pass `.run()` an object with those names, without the prefix. You can use SQLite's `?` or `?1` instead, but not beside names. Then `.run()` takes an object keyed by number, `{ 1: 42 }`.

### What a parameter takes

A parameter accepts the same values `.run()` returns for its type. You can pass a row straight into the next query:

| Affinity | A parameter takes |
| --- | --- |
| `INTEGER` | `number` |
| A `BIGINT`, `INT8` or `UNSIGNED BIG INT` column | `number` or `bigint` |
| `REAL` | `number` |
| `TEXT` | `string` |
| A `TEXT` column a `CHECK` limits to a list | the union of the list, written into the column or compared with it by `=`, `<>`, or `in`, with no cast |
| `BLOB` | `Uint8Array` |
| `NUMERIC`, a `BOOLEAN` or `DATE` column's included | `number`, `string` or `boolean` |
| A typed JSON parameter | what its schema admits |

For an `INTEGER` parameter, `.run()` binds whole numbers below 2^53 as SQLite `INTEGER`. Outside JSON parameters, `true` and `false` bind as `INTEGER` `1` and `0`. Integer division (`total_cents / :d`) and FTS5 `rowid` lookups then match a literal. Fractions like `2.5` stay `REAL`, and parameters that may be `REAL` keep the driver's binding. D1 and Durable Objects bind every number as `REAL`, and `sqlite3` binds one outside the 32-bit range as `REAL`.

A `BLOB` parameter takes only a `Uint8Array`. It rejects base64 or hex text, which SQLite would store as `TEXT`. Decode the text into a `Uint8Array` first.

SQLite stores `NaN` as `NULL`, so a parameter rejects `NaN`, inside JSON too.

Where the query takes no null for a JSON parameter, `null` is JSON's `null`, the text `null`. A `coalesce` or a null test doesn't make a parameter take null, so write `coalesce(:doc::nullable(json), doc)` to keep `doc` for `null`.

### Parameters without a type

SQLite can type a parameter only in these places:

- compared with a typed value, including inside a row comparison (`(created_at, id) < (:at, :id)`)
- written to a column by an `insert` or `update`
- in a `cast`, arithmetic, `limit` and `offset`, `in`, `between`, or a `case` branch
- as an argument of a built-in function in Reylo's table (`lower(:s)` is text, `abs(:n)` a number)

Anywhere else, such as a bare `select :x` or `:x is null`, the parameter is `unknown` until you cast it:

`main.ts`:

```ts
import echo, { type Params } from "./lite_echo.sql";
//                  ^? type Params = {
//                         value: unknown;
//                         count: number;
//                     }
```

`lite_echo.sql`:

```sql
select :value as value, :count::int as count
```

By default, such a parameter is a type-check error asking for a cast. With [`allow_untyped_params: true`](https://reylo.dev/docs/configuration#allow_untyped_params) in `.reylo.yaml`, it's typed `unknown` instead, as above.

### Parameters that may be null

A parameter accepts `null` in two places. Such a parameter is optional in `.run()`, and leaving it out passes `null`.

**Cast to `nullable(…)`**

A cast to `nullable(type)` makes the parameter that type or `null`.

SQLite:

```sql
select id, name
from users
where name = coalesce(:name::nullable(text), name)
```

```ts
// Params
{ name?: string | null }
// Returns
{ id: Id<number, "main.users.id">; name: string }[]
```

**Written to a nullable column**

Written directly into a column that accepts `NULL`, with no cast. A column accepts it unless it's `NOT NULL`, or has a check on `is not null` or on `typeof()` that refuses it. It also refuses `NULL` when passing `NULL` makes a `NOT NULL` generated column `NULL`, like `nu + 1`.

SQLite:

```sql
insert into orders (user_id, total_cents, ships_on)
values (:user_id, :total_cents, :ships_on)
```

```ts
// Params
{
  user_id: Id<number, "main.users.id">;
  total_cents: number;
  ships_on?: string | null;
}
// Returns
void
```

Any other cast sets the parameter's whole type, so `:email::text` never accepts `null`. Neither `coalesce` nor a null test makes a parameter nullable. A `nullable(…)` parameter written to a column that refuses `null` is an error.

### Casts

SQLite has no `::` casts, so Reylo turns `:p::type` into SQLite's `CAST`. It also checks your value against the type before the query runs, since SQLite's `CAST` never fails: `CAST('abc' AS INTEGER)` is 0. SQLite's own `cast(:p as …)` works too.

| You write | SQLite runs |
| --- | --- |
| `::int`, `::integer`, `::bigint` | `CAST(? AS INTEGER)` |
| `::real`, `::float`, `::float(1)`–`::float(53)`, `::double precision` | `CAST(? AS REAL)` (SQLite has only 64-bit `REAL`; precisions outside 1–53 are refused) |
| `::text`, `::varchar(20)` | `CAST(? AS TEXT)` |
| `::numeric`, `::decimal` | `CAST(? AS NUMERIC)` |
| `::date`, `::time`, `::timestamp`, `::uuid` | `CAST(? AS TEXT)`, since SQLite's `CAST` to a date reads `'2026-10-12'` as 2026 |
| `::blob` | `CAST(? AS BLOB)` |
| `::json`, `::jsonb` | `json(?)`, `jsonb(?)` |
| `::boolean` | An error, since SQLite has no boolean: pass 1 or 0 and write `::integer` |
| An array, such as `::text[]` | An error, since SQLite has no arrays |

The check rejects a non-integer for `::int`, and any value outside SQLite's 64-bit range.

A date, time, or UUID member of `::rows(…)` is cast to `TEXT` too where a `from` or `join` reads it, so it takes a `string`. For Unix time, write the member as `integer`. Right after `insert into`, it takes whatever its column stores.

## Database errors

With [`.try()`](https://reylo.dev/docs/typescript/api#try), an error SQLite raised comes back as `{ error }`, with the same fields on every driver:

| Field | What it holds |
| --- | --- |
| `code` | The result code's name, as `"SQLITE_CONSTRAINT_UNIQUE"`: the most specific one your driver gives |
| `errcode` | Its number, as `2067` |
| `message` | SQLite's message |
| `table`, `columns` | On a unique, not-null or `STRICT` type violation, the table and its columns |
| `constraint` | On a check the row fails, the check's name, or its expression when it has none; on a unique index of an expression, the index |

Most drivers give the extended code, such as `SQLITE_CONSTRAINT_UNIQUE`. The `sqlite3` driver and the `sqlite` package give only the primary one, `SQLITE_CONSTRAINT`. Turso's engine gives none, so only `message` names the failure. SQLite doesn't name the foreign key a row fails.

When the query fires no trigger, its error type is narrowed. A unique, not-null or `STRICT` violation names only the tables and columns it writes. A `CHECK` isn't narrowed, since SQLite's catalog doesn't name it.

## Drivers

Reylo decodes its query results itself, so your connection's settings don't affect Reylo's queries, or the reverse. Type checking needs no driver. It reads your schema from the database file.

Synchronous drivers return results directly with no promise:

- `better-sqlite3`, `node:sqlite`, and `bun:sqlite`
- SQLite Wasm and `sql.js`
- Cloudflare Durable Objects

All other SQLite drivers return promises and check an [`AbortSignal`](https://reylo.dev/docs/typescript/api#cancellation) before sending.

Each example below runs this query:

```sql
select id, name, email from users where id = :id
```

### `better-sqlite3`

Pass the connection `new Database()` opens:

`main.ts`:

```ts
import Database from "better-sqlite3";
import { reylo } from "reylo/adapters/better-sqlite3";
import getUser from "./lite_get_user.sql";

const db = reylo(new Database("app.db"));
const user = db.run(getUser, { id: 1 });
```

An integer past 2^53 comes back exact. Packages with the same API work too, such as `libsql` and the `Database` of `@tursodatabase/database/compat`.

### `node:sqlite`

Pass a `DatabaseSync`:

`main.ts`:

```ts
import { DatabaseSync } from "node:sqlite";
import { reylo } from "reylo/adapters/node-sqlite";
import getUser from "./lite_get_user.sql";

const db = reylo(new DatabaseSync("app.db"));
const user = db.run(getUser, { id: 1 });
```

An integer past 2^53 comes back exact.

### `bun:sqlite`

Pass the connection `new Database()` opens:

`main.ts`:

```ts
import { Database } from "bun:sqlite";
import { reylo } from "reylo/adapters/bun-sqlite";
import getUser from "./lite_get_user.sql";

const db = reylo(new Database("app.db"));
const user = db.run(getUser, { id: 1 });
```

An integer past 2^53 comes back exact. Bun can wrap a `bigint` outside SQLite's 64-bit range. So Reylo rejects such a parameter on every driver.

### libSQL

Pass the client, or a transaction taken from it:

`main.ts`:

```ts
import { createClient } from "@libsql/client";
import { reylo } from "reylo/adapters/libsql";
import getUser from "./lite_get_user.sql";

const db = reylo(createClient({ url: "file:app.db", intMode: "bigint" }));
const user = await db.run(getUser, { id: 1 });
```

An integer past 2^53 comes back exact with `intMode: "bigint"` or `"string"`. With the default `intMode`, libSQL throws a `RangeError`. With `"string"`, an integer in an `unknown` column comes back as a string of digits.

### Turso engine

Pass the connection `connect()` resolves to, or the transaction `.transactionAsync()` hands its callback:

`main.ts`:

```ts
import { connect } from "@tursodatabase/database";
import { reylo } from "reylo/adapters/turso";
import getUser from "./lite_get_user.sql";

const db = reylo(await connect("app.db"));
const user = await db.run(getUser, { id: 1 });
```

The synchronous `Database` from `@tursodatabase/database/compat` uses `reylo/adapters/better-sqlite3`:

`main.ts`:

```ts
import { Database } from "@tursodatabase/database/compat";
import { reylo } from "reylo/adapters/better-sqlite3";
import getUser from "./lite_get_user.sql";

const db = reylo(new Database("app.db"));
const user = db.run(getUser, { id: 1 });
```

An integer past 2^53 comes back exact. Turso binds the number `2 ** 63` as 2^63 − 1, so Reylo rejects it.

Reylo needs `@tursodatabase/database` 0.6.1 or later. For Turso Cloud over HTTP, pass a client of `@libsql/client` to `reylo/adapters/libsql`. `@tursodatabase/serverless` isn't supported.

### SQLite Wasm

Pass an `oo1` database of `@sqlite.org/sqlite-wasm`, such as an `OpfsDb` in a worker:

`main.ts`:

```ts
import sqlite3InitModule from "@sqlite.org/sqlite-wasm";
import { reylo } from "reylo/adapters/sqlite-wasm";
import getUser from "./lite_get_user.sql";

const sqlite3 = await sqlite3InitModule();
const db = reylo(new sqlite3.oo1.OpfsDb("/app.db"));
const user = db.run(getUser, { id: 1 });
```

An integer past 2^53 comes back exact. Before SQLite Wasm 3.55.0, whole numbers bound as 64-bit integers and wrapped past ±2^63. So Reylo rejects parameters such as `1e20` on older versions.

### sql.js

Pass a `Database` of `sql.js` 1.17.0 or later:

`main.ts`:

```ts
import initSqlJs from "sql.js";
import { reylo } from "reylo/adapters/sql.js";
import getUser from "./lite_get_user.sql";

const SQL = await initSqlJs();
const db = reylo(new SQL.Database());
const user = db.run(getUser, { id: 1 });
```

An integer past 2^53 comes back exact. Earlier releases bind a BigInt as text and throw SQLite's errors without a code, so Reylo refuses them.

### Cloudflare D1

Pass the binding, or a session from `.withSession()`:

`main.ts`:

```ts
import type { D1Database } from "@cloudflare/workers-types";
import { reylo } from "reylo/adapters/d1";
import getUser from "./lite_get_user.sql";

export default {
  async fetch(request: Request, env: { DB: D1Database }) {
    const db = reylo(env.DB);
    return Response.json(await db.run(getUser, { id: 1 }));
  },
};
```

D1 supports [`.batch()`](https://reylo.dev/docs/d1#batches) instead of `.transaction()`.

It rounds an integer past 2^53, so Reylo throws an error rather than return it, even for a `BIGINT` column. A whole number from 2^53 to 2^63 in a column with no type throws too, since it may be such an integer. D1 sends each row as JSON, so a `REAL`'s infinity comes back as `null`, and -0 as 0. It sends an infinity parameter as `null` too, so Reylo refuses `Infinity` and `-Infinity` on D1.

### Durable Objects

Pass the object's `ctx.storage`:

`main.ts`:

```ts
import { DurableObject } from "cloudflare:workers";
import { reylo } from "reylo/adapters/durable-objects";
import getUser from "./lite_get_user.sql";

export class Board extends DurableObject {
  db = reylo(this.ctx.storage);

  user(id: number) {
    return this.db.run(getUser, { id });
  }
}
```

The storage rounds an integer past 2^53, so Reylo throws rather than return one, even from a `BIGINT` column. A whole number from 2^53 to 2^63 in a column with no type throws too, since it may be such an integer. It can't bind a `bigint` parameter past 2^53 either. Reylo rejects one unless it's written to a `BIGINT` column.

### `sqlite3`

Pass the connection `new sqlite3.Database()` opens:

`main.ts`:

```ts
import sqlite3 from "sqlite3";
import { reylo } from "reylo/adapters/sqlite3";
import getUser from "./lite_get_user.sql";

const db = reylo(new sqlite3.Database("app.db"));
const user = await db.run(getUser, { id: 1 });
```

The driver rounds an integer past 2^53, so Reylo throws rather than return one, even from a `BIGINT` column. A whole number from 2^53 to 2^63 in a column with no type throws too, since it may be such an integer. It can't bind a `bigint` parameter past 2^53 either. Reylo rejects one unless it's written to a `BIGINT` column.

### `sqlite`

Pass the connection `open()` resolves to:

`main.ts`:

```ts
import { open } from "sqlite";
import sqlite3 from "sqlite3";
import { reylo } from "reylo/adapters/sqlite";
import getUser from "./lite_get_user.sql";

const db = reylo(await open({ filename: "app.db", driver: sqlite3.Database }));
const user = await db.run(getUser, { id: 1 });
```

The driver rounds an integer past 2^53, so Reylo throws rather than return one, even from a `BIGINT` column. A whole number from 2^53 to 2^63 in a column with no type throws too, since it may be such an integer. It can't bind a `bigint` parameter past 2^53 either. Reylo rejects one unless it's written to a `BIGINT` column.

### `Bun.sql`

Pass the client, or a transaction or savepoint taken from it:

`main.ts`:

```ts
import { SQL } from "bun";
import { reylo } from "reylo/adapters/bun-sql";
import getUser from "./lite_get_user.sql";

const sql = new SQL({
  adapter: "sqlite",
  filename: "app.db",
  safeIntegers: true,
});
const db = reylo(sql);
const user = await db.run(getUser, { id: 1 });
```

Without `safeIntegers`, Bun rounds an integer past 2^53, so Reylo throws rather than return one. A whole number from 2^53 to 2^63 in a column with no type throws either way, since it may be such an integer. Before Bun 1.4.4, `Bun.sql` returns no rows for a query with a `"` inside a single-quoted string. Pass such text as a parameter instead.

### Drizzle

Pass a Drizzle connection to the `reylo()` of the driver under it. To join a transaction Drizzle opened, wrap its `tx`:

`main.ts`:

```ts
import { drizzle } from "drizzle-orm/better-sqlite3";
import { reylo } from "reylo/adapters/better-sqlite3";
import getUser from "./lite_get_user.sql";

const db = drizzle("app.db");
const user = reylo(db).run(getUser, { id: 1 });

db.transaction((tx) => reylo(tx).run(getUser, { id: 1 }));
```

Each driver's entry point is the one its section above names. A Drizzle connection over D1, for example, goes to `reylo/adapters/d1`.

### Knex

Pass a Knex instance over `better-sqlite3` or `sqlite3`, or a transaction or savepoint taken from it. Knex hands out its connection through a promise, so await each call on either driver:

`main.ts`:

```ts
import knex from "knex";
import { reylo } from "reylo/adapters/knex";
import getUser from "./lite_get_user.sql";

const db = reylo(knex({ client: "better-sqlite3", connection: { filename: "app.db" } }));
const user = await db.run(getUser, { id: 1 });
```

An abort with `{ signal }` also stops waiting for a connection from Knex's pool.

### Effect (preview)

Run a query inside an Effect with `effect(query, params)` from `reylo/effect`. It reads `SqlClient` from context and uses the active transaction inside `sql.withTransaction()`:

`main.ts`:

```ts
import { Effect } from "effect";
import { SqliteClient } from "@effect/sql-sqlite-node";
import { SqlClient } from "effect/sql";
import { effect } from "reylo/effect";
import getUser from "./lite_get_user.sql";

const db = SqliteClient.layer({ filename: "app.db" });

const program = Effect.gen(function* () {
  const user = yield* effect(getUser, { id: 1 });
  const sql = yield* SqlClient.SqlClient;
  yield* sql.withTransaction(effect(getUser, { id: 1 }));
});

await Effect.runPromise(program.pipe(Effect.provide(db)));
```

Requires Effect 4.1.6 or later. Database errors fail the Effect with `SqlError`, while refused values and row-count mismatches are defects.

Supported SQLite clients:

- `@effect/sql-sqlite-node` and `@effect/sql-sqlite-bun`
- `@effect/sql-sqlite-do` and `@effect/sql-d1`
- `@effect/sql-libsql`

## Migrations

Model your SQLite schema in `reylo/schema.sql`, automate safe table rebuilds, and run migrations from the CLI or in-process:

```terminal
$ reylo migrate init
$ reylo migrate new add_bio
$ reylo migrate deploy --dry-run
```

Reylo Migrate automates foreign-key-safe table rebuilds and runs migrations in-process or on edge runtimes ([SQLite migrations](https://reylo.dev/docs/migrate/sqlite)).

## Limits

What Reylo can't type on SQLite, and what to do instead:

| Limit | Instead |
| --- | --- |
| Declared types outside a `STRICT` table, which SQLite doesn't enforce, so Reylo's types there are optimistic. A value of another kind makes `.run()` throw where a query returns it as it is, but it's returned as it is inside JSON a query builds, and a function of it, such as `ceil()` or `substr()`, can return `NULL` where Reylo types a value | Make tables `strict` where you can |
| A `rows(…)` or `row(…)` member whose name holds a backslash or a double quote: it's an error, since SQLite before 3.47, as in libSQL, reads a double quote's member from another key, and MySQL can misread either character | Rename the member, and for an insert its column |
| A `rows(…)` or `row(…)` member whose name starts with `reylo.` (in any case), reserved for Reylo's own columns and tables: it's an error | Rename the member, and for an insert its column |
| Rows a `check` never tested: ones written under `pragma ignore_check_constraints`, and on libSQL ones already there when `alter table … alter column` adds the check. A column the check makes non-null can still be `NULL` in one, a column it limits to a list can hold another string, and a column it limits to one `typeof()` can hold another kind of value | Look for them with `pragma integrity_check` |
| Functions your app registers, or an extension's, which Reylo's SQLite doesn't have: the type check fails with "no such function" | Call the function in TypeScript on what `.run()` returns |
| A function your app registers under a built-in's name, such as `lower`, which your connection then calls: Reylo types it as SQLite's built-in | Register it under a name of its own |
| Attached databases and `TEMP` tables, since the type check reads one database file | None: a query on one is an error in the type check |
| Virtual table modules on a driver the type check doesn't run the query on, such as `bun:sqlite` or a Durable Object: Reylo's SQLite has FTS3, FTS4, FTS5, R-tree, Geopoly and `dbstat` | Check that driver's SQLite yourself |
| `REAL` arithmetic with no answer, such as `1e999 * 0`, which SQLite returns as `NULL` where Reylo types a number | Write `coalesce(price * qty, 0)` where a `REAL` may hold an infinity |
| Integer arithmetic that overflows 64 bits, such as `9223372036854775807 + 1` or `(9223372036854775807 + 1) / 2`: SQLite returns a `REAL`, and `.run()` throws on whole numbers from 2^53 through 2^63 (and their negatives) on `better-sqlite3`, libSQL and `sqlite3`, plus in built JSON where the number reads back in that range, because they can't be told from a rounded integer | Cast an operand to `real` where a result may overflow 64 bits, as `cast(n as real) + 1` |
| A statement other than a query, such as `create index` or `pragma table_info(users)` | None: it returns nothing, or rows whose columns are all `unknown` and nullable |
| A file of several statements, such as a migration | Put each statement in a file of its own |
| A view, subquery or `WITH` query with six or more columns sharing one name (such as `select *` over joins): after `c0:4`, SQLite appends a random number each time it reads the schema or prepares the query, so the name differs between type checking and runtime and Reylo refuses a query that returns it | Give the columns distinct names with `as` where they're made |
| A string in double quotes, such as `select "hello"`, which SQLite reads as text when no column has that name: `better-sqlite3`, `node:sqlite`, libSQL, Turso and SQLite Wasm refuse it, so the type check does too, with SQLite's message, though `sqlite3`, `sqlite` and `bun:sqlite` run it | Write the string in single quotes, `select 'hello'` |
| Qualified `a.*` for a table left of a `RIGHT` or `FULL JOIN` with `USING` or `NATURAL`: SQLite 3.54 returns `a`'s column while earlier releases return the merged column, so Reylo types it `unknown` when those columns have different types | Name the column you mean, as `a.id` or `b.id`, instead of `a.*` |
