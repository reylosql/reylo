# MySQL

> How Reylo infers types from SQL queries on MySQL. Each column's type in TypeScript and Rust, null values, row counts, parameters, drivers and limits.

[Reylo](https://reylo.dev/) is an engine that infers the types of SQL queries from your live database, for TypeScript and Rust.

| | |
| --- | --- |
| MySQL versions | 8.0.38 or later; tested on 8.0.38 and 8.4 |
| Connection | A `mysql://` URL in `DATABASE_URL` or [`direct_url`](https://reylo.dev/docs/configuration#direct_url) |
| Drivers | In TypeScript, `mysql2`, `mariadb`, PlanetScale and `Bun.sql`, Drizzle over `mysql2` or PlanetScale, Knex over `mysql2` or `mariadb`, and Effect over `@effect/sql-mysql2` ([Drivers](https://reylo.dev/docs/mysql#drivers)); in Rust, sqlx |
| Type checking | Reylo's engine connects to MySQL itself. Your project needs no driver for it |
| Migrations | Declarative `schema.sql` diffing, lock and table-copy guards, shadow-DB dry runs, and programmatic `migrate(pool)` ([MySQL migrations](https://reylo.dev/docs/migrate/mysql)) |

```sql
create table users (
  id int auto_increment primary key,
  name varchar(100) not null,
  email varchar(255) unique,
  role enum('admin', 'member') not null default 'member',
  active boolean not null default true,
  created_at datetime(3) not null default (utc_timestamp(3))
);

create table orders (
  id bigint auto_increment primary key,
  user_id int not null,
  total decimal(12, 2) not null,
  placed_at datetime(6) not null default (utc_timestamp(6)),
  ships_on date,
  receipt blob,
  foreign key (user_id) references users (id)
);

create table events (
  id int auto_increment primary key,
  kind varchar(10) not null,
  payload json not null check (json_schema_valid('{
    "type": "object",
    "properties": {
      "x": { "type": "integer" },
      "code": { "type": "string" }
    },
    "required": ["x"]
  }', payload))
);
```

## Where types come from

Reylo types each query from MySQL's own analysis of it.

Reylo [prepares](https://dev.mysql.com/doc/refman/8.4/en/sql-prepared-statements.html) each query on your live database to read its parameter and column types. It then infers parameter nullability, row counts, and built JSON shapes.

## Data types

Each MySQL type has one TypeScript type and one Rust type.

**TypeScript**

In TypeScript, `.run()` returns the same value for a type on every driver. The exceptions are a [`FLOAT`'s last digits](https://reylo.dev/docs/mysql#decimals) and what [`Bun.sql` loses](https://reylo.dev/docs/mysql#drivers):

| SQL type | TypeScript | The value `.run()` returns |
| --- | --- | --- |
| `TINYINT`, `SMALLINT`, `MEDIUMINT`, `INT`, `YEAR` | `number` | `2026` |
| `BIGINT`, `BIGINT UNSIGNED`, `COUNT(*)` | `bigint` | `9007199254740993n` |
| `BOOLEAN` (a `TINYINT(1)`), `BIT(1)` | `boolean` | `true` |
| A comparison, `IS NULL`, `IN`, `BETWEEN`, `LIKE`, `EXISTS`, `NOT`, `AND`, `OR`, and a test such as `json_contains(…)` | `boolean` | `false` |
| `DECIMAL`, `SUM(…)`, `AVG(…)`, `/` | `string` | `"12.50"` |
| `FLOAT`, `DOUBLE` | `number`, but not `NaN` or an infinity | `1.1` |
| `CHAR`, `VARCHAR`, `TEXT` | `string` | `"Ada"` |
| `ENUM` | the union of its labels | `"member"` |
| `SET` | a `Set` of its labels, its members in the order the column declares them | `new Set(["a", "c"])` |
| `DATE` | `string` | `"2026-10-20"` |
| `DATETIME`, `TIMESTAMP` | `string` | `"2026-10-20T10:00:00.123"` |
| `TIME` | `string` | `"10:00:00"` |
| `JSON` | `Json` | `{ a: 1 }` |
| `JSON` a JSON Schema `CHECK` holds | what the schema admits | `{ x: 10 }` |
| `json_object(…)`, `json_array(…)`, `json_arrayagg(…)`, `json_objectagg(…)` | the object, tuple, or array it builds | `{ total: 12.5 }` |
| `BINARY`, `VARBINARY`, `BLOB`, `BIT` wider than 1 | `Uint8Array` | `Uint8Array.of(1, 2, 255)` |
| `GEOMETRY` | `unknown` | its bytes, a `Uint8Array` |
| `VECTOR` | `number[]` | `[1, 2.5, -3]` |

**Rust**

In Rust, `#[reylo::sql]` writes these types:

| SQL type | Rust |
| --- | --- |
| `TINYINT`, `SMALLINT`, `MEDIUMINT`, `INT`, `YEAR` | `i8`, `i16`, `i32`, `i32`, `u16`; `u8` to `u32` when `UNSIGNED` |
| `BIGINT`, `BIGINT UNSIGNED`, `COUNT(*)` | `i64`, `u64` |
| `BOOLEAN` (a `TINYINT(1)`), `BIT(1)` | `bool` |
| A comparison, `IS NULL`, `IN`, `BETWEEN`, `LIKE`, `EXISTS`, `NOT`, `AND`, `OR` | `bool` |
| `DECIMAL`, `SUM(…)`, `AVG(…)`, `/` | `rust_decimal::Decimal` or `bigdecimal::BigDecimal` |
| `FLOAT`, `DOUBLE` | `f32`, `f64` |
| `CHAR`, `VARCHAR`, `TEXT` | `String` |
| `ENUM` | an enum the module holds |
| `SET` | a `Vec` of an enum the module holds |
| `DATE` | `jiff::civil::Date`, `chrono::NaiveDate`, or `time::Date` |
| `DATETIME` | `jiff::civil::DateTime`, `chrono::NaiveDateTime`, or `time::PrimitiveDateTime` |
| `TIMESTAMP` | `jiff::Timestamp`, `chrono::DateTime<Utc>`, or `time::OffsetDateTime` |
| `TIME` | `jiff::SignedDuration`, or sqlx's `MySqlTime` with `chrono` or `time` |
| `JSON` | `serde_json::Value` |
| `JSON` a JSON Schema `CHECK` holds | sqlx's `Json` of what the schema admits |
| `json_object(…)`, `json_arrayagg(…)`, `json_objectagg(…)` | sqlx's `Json` of what it builds (`BTreeMap<String, V>` for `json_objectagg`) |
| `json_array(…)` | sqlx's `Json` of a tuple, such as `Json<(i32, String)>` |
| `BINARY`, `VARBINARY`, `BLOB` | `Vec<u8>` |
| `BIT` wider than 1 | `u64` |
| `GEOMETRY` | `Vec<u8>` |
| `VECTOR` | `Vec<f32>` (sqlx 0.9; on sqlx 0.8, cast to `binary`) |

The decimal and date types come from the [features you turn on](https://reylo.dev/docs/rust#install). A `rust_decimal::Decimal` holds about 28 digits. A `DECIMAL` with more fails when the row is read, so pick `bigdecimal` for those.

Keep sqlx's UTC session default for `TIMESTAMP`. Any other session shifts the time without sending an offset, and sqlx assumes UTC.

The TypeScript examples below pair a SQL value with what `.run()` returns for it. So `select <SQL> as v` returns the row `{ v: <JavaScript> }`.

### Integers

A `BIGINT`, signed or unsigned, comes back as a JavaScript `bigint`. So do `COUNT(*)` and most integer expressions, such as `id + 1` and `length(name)`. MySQL computes them as `BIGINT`. To get a `number`, cast to `double`:

`main.ts`:

```ts
import countOrders from "./my_count_orders.sql";

const counts = await db.run(countOrders);
//    ^? const counts: {
//           total: bigint;
//           total_number: number;
//       }
```

`my_count_orders.sql`:

```sql
select count(*) as total, cast(count(*) as double) as total_number
from orders
```

If an expression's type depends on the value you pass, it's typed as every type it could be. MySQL may compute `:n + 1` as a `BIGINT`, a `DOUBLE`, or a `DECIMAL`, so it's `bigint | number | string`.

- `CAST(1 AS SIGNED) + 1` → `2n`
- `CAST(1.5 AS DOUBLE) + 1` → `2.5`
- `CAST(1.5 AS DECIMAL(2,1)) + 1` → `"2.5"`

### IDs

In TypeScript, an unambiguous foreign key takes the ID type of its primary key:

`main.ts`:

```ts
import orders from "./my_orders_by_user.sql";

const rows = await db.run(orders, { user: 42 });
//    ^? const rows: {
//           id: Id<bigint, "orders.id">;
//           user_id: Id<number, "users.id">;
//       }[]
```

`my_orders_by_user.sql`:

```sql
select id, user_id from orders where user_id = :user
```

This works for single-column primary keys that are integers, `char`, or `varchar`. Boolean `tinyint(1)` keys stay plain. Each key is named `table.column` in the current database.

- **Parameters.** A parameter takes the key's ID type when you write it to the column, or compare the two with `=`, `<>`, `in`, or `not in`.
- **Where parameters stay plain.** Inside a subquery in `where`.
- **Joins.** Name the table in the filters of a joined `update` or `delete`, or of a join inside a `union` or a derived table, as in `p.writer = :user`. Otherwise, the parameter stays plain.

Pass a plain value or an ID of the right type. Composite and alternate unique keys keep plain types. So do casts, expressions, and views. An ID widened to a plain primitive loses the distinction. To turn the check off, set [`js.brand_ids`](https://reylo.dev/docs/configuration#jsbrand_ids) to `false`.

### Decimals

A `DECIMAL` comes back as its exact text, in the column's scale. So do `SUM(…)`, `AVG(…)`, and division, which MySQL computes as `DECIMAL`. A `sum(total)` returns `"19.75"`, and `id / 2` returns `"0.5000"`.

A `FLOAT` is a 32-bit float. On `mysql2` and `mariadb` 3, it comes back as its exact value. PlanetScale, `Bun.sql`, and `mariadb` 2 may round it to its shorter text, such as `1.1`. So may any driver through Hyperdrive. A `DOUBLE` is the same on every driver.

- `CAST(1.1 AS FLOAT)` → `1.100000023841858`
- `CAST(1.1 AS DOUBLE)` → `1.1`

### Dates and times

Dates and times come back as strings, never as a `Date`. Each is the text MySQL writes, with a `T` between the date and the time:

`main.ts`:

```ts
import orderDates from "./my_order_dates.sql";

const order = await db.run(orderDates, { id: 1 });
//    ^? const order: {
//           placed_at: string;
//           ships_on: string | null;
//       } | null
```

`my_order_dates.sql`:

```sql
select placed_at, ships_on from orders where id = :id
```

If your runtime has `Temporal`, read the value with `Temporal.PlainDateTime.from()`.

**Fractions of a second**

A value has as many fraction digits as its type. A `DATETIME(3)` always has three, and a `DATETIME` has none.

- `CAST('2026-10-20 10:00:00.123456' AS DATETIME(6))` → `"2026-10-20T10:00:00.123456"`
- `CAST('2026-10-20 10:00:00' AS DATETIME(3))` → `"2026-10-20T10:00:00.000"`
- `CAST('2026-10-20 10:00:00' AS DATETIME)` → `"2026-10-20T10:00:00"`

- **A `TIMESTAMP`'s zone.** MySQL returns a `TIMESTAMP` in the session's `time_zone`. Reylo can't know it, so the text has no zone. To read UTC, run `set time_zone = '+00:00'` on the connection. Or store UTC in a `DATETIME` with `utc_timestamp()`, as in the schema above.
- **Year 0000.** MySQL's default `sql_mode` refuses `0000-00-00`, but it stores other dates in year 0000. Date arithmetic reaches them too: `last_day('0000-02-01')` is `"0000-02-28"`. So the [type descriptors](https://reylo.dev/docs/typedefs) of `DATE` and `DATETIME` start at 0000-01-01.

### UUIDs

MySQL has no UUID type.

Store a UUID as text, or as bytes in a `BINARY(16)` column. Look bytes up with `uuid_to_bin(:id)`, and read them with `bin_to_uuid(id)`:

```sql
-- Schema
create table sessions (
  id binary(16) primary key,
  user_name varchar(50) not null
);
```

MySQL:

```sql
select bin_to_uuid(id) as id, user_name
from sessions
where id = uuid_to_bin(:id)
```

```ts
// Params
{ id: string }
// Returns
{ id: string; user_name: string } | null
```

In Rust, Reylo can convert it for you. Turn on its `uuid` feature, and declare the parameter and the field as a `Uuid`:

```rust
#[reylo::sql("select id, user_name from sessions where id = :id")]
pub mod get_session {
    pub struct Params { pub id: uuid::Uuid }
    pub struct Row { pub id: uuid::Uuid }
}

let id: uuid::Uuid = "019a6b2c-3d4e-7f80-9a1b-2c3d4e5f6071".parse()?;
let session = get_session::Query { id }.run(&pool).await?;
```

This works for a `CHAR(36)` column too. A value that isn't a UUID is an error when the row is read.

Some tables store `uuid_to_bin(id, 1)`, which moves the time bytes to the front. Read those with `bin_to_uuid(id, 1)`, and compare them with `uuid_to_bin(:id, 1)`. Without the `1`, you get a different UUID.

### Truth values

MySQL has no boolean type. A `BOOLEAN` column is a `TINYINT(1)`, and a comparison returns 1 or 0. Reylo types `TINYINT(1)` and `BIT(1)` columns as `boolean`, along with every comparison your query makes:

`main.ts`:

```ts
import userFlags from "./my_user_flags.sql";

const rows = await db.run(userFlags);
//    ^? const rows: {
//           id: Id<number, "users.id">;
//           active: boolean;
//           is_admin: boolean;
//       }[]
```

`my_user_flags.sql`:

```sql
select id, active, role = 'admin' as is_admin from users
```

How MySQL counts a boolean:

**What counts**

Comparisons and logical operators are typed `boolean`:

```sql
= <> < > in between like regexp exists
is not and or xor || true false
-- and a case, if, coalesce, ifnull, nullif or subquery of them
```

The `||` operator joins strings instead where your `sql_mode` has `PIPES_AS_CONCAT`.

In Rust, a statement with `||` fails to compile, since sqlx turns that mode on. Write `or` or `concat(a, b)`.

- `'Ada' LIKE 'B%'` → `false`
- `IF(1 = 1, TRUE, FALSE)` → `true`

**Where MySQL hides the column**

A boolean column stays `boolean` through a view, a subquery in `from`, or a `with` query. It becomes a number where MySQL hides the column, such as in `max(active)`.

- `TRUE + 0` → `1n`
- `max(1 = 1)` → `1n`
- `(SELECT b FROM (SELECT 1 = 1 AS b) d)` → `1n`

- **Values other than 0 and 1.** A `TINYINT(1)` can hold any number from −128 to 127. Reylo reads 0 and 1 as `false` and `true`. For any other value, it throws an error naming the column. Store only 0 or 1, or read the number with `active + 0`.

### JSON

A `JSON` column is typed `Json`, any JSON value. A `JSON_SCHEMA_VALID` check narrows it. JSON your query builds is narrower too. Reylo exports the type:

```ts
type Json = string | number | boolean | null | { [key: string]: Json | undefined } | Json[];
```

A constrained column gets its schema's type:

`main.ts`:

```ts
import events from "./my_events.sql";

const rows = await db.run(events);
//    ^? const rows: {
//           kind: string;
//           payload: {
//               x: number;
//               code?: string;
//           };
//       }[]
```

`my_events.sql`:

```sql
select kind, payload from events
```

JSON your query builds with `json_object`, `json_array`, `json_arrayagg`, and `json_objectagg` is typed from what you put in it:

`main.ts`:

```ts
import orderSummaries from "./my_order_summaries.sql";

const rows = await db.run(orderSummaries);
//    ^? const rows: {
//           name: string;
//           summary: {
//               total: string;
//               placed_at: string;
//           };
//       }[]
```

`my_order_summaries.sql`:

```sql
select u.name,
  json_object('total', o.total, 'placed_at', o.placed_at) as summary
from orders o
join users u on u.id = o.user_id
```

What to know about built JSON:

- **Nulls.** A `NULL` value is a JSON `null` under its key. MySQL has no clause to leave the key out.
- **Duplicate keys.** Passing one to `json_object()` is a type error.
- **Aggregates.** Inside `json_object`, put an aggregate beside the query's columns wherever its `group by` allows. With `group by u.id`, `json_object('name', u.name, 'posts', count(*))` is `{ name: string; posts: bigint }`.
- **Nested `JSON` columns.** One may be `null`, even when `NOT NULL`, since JSON has a `null` of its own.
- **Subqueries.** It keeps its type through a subquery in `from`, a `with` query, a `lateral` one, or a view.

A schema's type carries through `json_arrayagg`:

`main.ts`:

```ts
import eventsByKind from "./my_events_by_kind.sql";

const groups = await db.run(eventsByKind);
//    ^? const groups: {
//           kind: string;
//           payloads: {
//               x: number;
//               code?: string;
//           }[];
//       }[]
```

`my_events_by_kind.sql`:

```sql
select kind, json_arrayagg(payload) as payloads
from events
group by kind
```

What changes inside JSON:

**Values inside a document**

Inside JSON, a value is what its column would be, with your [codecs](https://reylo.dev/docs/configuration#jscodecs) applied. These values differ:

- **Numbers that share a key.** In two branches of a `CASE`, a number beside a `DECIMAL` is its digits too: `5` is `"5"`. Beside a `BIGINT`, an integer is a `bigint` too: `5n`. A boolean beside a number may be `1` or `0`.
- **`DECIMAL` beside untyped JSON.** If it shares a key with untyped JSON, it's a number. The same goes under a `decimal` codec, beside another object's plain text. Where a number wouldn't keep its digits, Reylo throws an error naming the column. Cast it to text.
- **Integers a JSON Schema `CHECK` holds.** One past 2^53 throws an error naming its column, since `JSON.parse` rounds it. Give it `"format": "int64"` for a `bigint`, or read its digits with `payload ->> '$.big'`.
- **Integers beside a `DOUBLE`.** Where a `BIGINT` shares a place with a `DOUBLE`, as in two members of a `oneOf`, magnitudes of 2^53–2^63 throw. For a `BIGINT UNSIGNED` or a schema's integer, it's 2^53–2^64. Cast to text.
- **Long numbers.** A number with more digits than JavaScript keeps is rounded in untyped JSON, and where a JSON Schema says `"number"`. Cast it to text.
- **Dates, times, sets, and binary data that share a key.** Beside other text, or a date of another precision, one is the text MySQL writes, even with a codec.

What each returns:

- `json_object('n', CAST(1.50 AS DECIMAL(10,2)))` → `{ n: "1.50" }`
- `json_object('n', CAST(9007199254740993 AS SIGNED))` → `{ n: 9007199254740993n }`
- `CAST('{"n": 9007199254740993}' AS JSON)` → `{ n: 9007199254740992 }`
- `json_object('at', CAST('2026-10-20 10:00:00' AS DATETIME))` → `{ at: "2026-10-20T10:00:00" }`
- `json_object('hash', x'00ff')` → `{ hash: Uint8Array.of(0, 255) }`
- `json_object('b', 1 = 1)` → `{ b: true }`

MySQL also changes large `TIME` values, computed decimals, and spatial SRIDs inside JSON:

| Value | Inside JSON |
| --- | --- |
| `TIME` of 32 hours or more | hours modulo 32 before MySQL 9.5.0, including 8.0 and 8.4; use `CAST(t AS CHAR)` |
| `AVG()` of exact values | 9 truncated fraction digits instead of the column's scale, as `/` was before 9.3.0 |
| A computed `DECIMAL` | no padding zeros: with a `price` of 12.50, `coalesce(price, 1.555)` is `"12.50"`, and `"12.500"` as a column |
| `GEOMETRY` | GeoJSON with no SRID before 9.5.0; from 9.5.0, a `crs` member such as `"urn:ogc:def:crs:EPSG::3857"` |

What MySQL 8.4 returns for `TIME` and `AVG()`:

- `json_object('t', CAST('838:59:59' AS TIME))` → `{ t: "06:59:59" }`
- `json_array(avg(x))` over `1, 2, 2` (column `1.6667`) → `["1.666666666"]`

**UTF-16 and UTF-32 text**

MySQL writes text in `utf16`, `utf16le`, `utf32`, or `ucs2` into JSON as its bytes. Reylo refuses it inside built JSON, whether it comes from a text, `ENUM`, or `SET` column, a view, or an expression. The error names the column that holds the document. Convert the text to `utf8mb4` first:

- `json_object('k', CONVERT(CONVERT('Ada' USING utf16) USING utf8mb4))` → `{ k: "Ada" }`

**Values read from the column**

Read a value with `->`, `->>`, or `json_extract`, and the schema types it. It's non-null where the schema requires each key:

```sql
-- Schema
create table orders (
  id bigint auto_increment primary key,
  details json not null check (json_schema_valid('{
    "type": "object",
    "properties": {
      "status": { "enum": ["open", "shipped"] },
      "customer": {
        "type": "object",
        "properties": {
          "name": { "type": "string" },
          "plan": { "enum": ["free", "pro"] }
        },
        "required": ["name", "plan"],
        "additionalProperties": false
      }
    },
    "required": ["status", "customer"]
  }', details))
);
```

MySQL:

```sql
select details ->> '$.status' as status,
  json_arrayagg(details -> '$.customer') as customers,
  json_arrayagg(details ->> '$.customer.plan') as plans
from orders
group by details ->> '$.status'
```

```ts
// Params
void
// Returns
{
  status: "open" | "shipped";
  customers: { name: string; plan: "free" | "pro" }[];
  plans: ("free" | "pro")[];
}[]
```

A path takes plain keys and array indexes, such as `$.items[0].sku` or `$.tags[last]`. An index needs a schema that says an array is there. A wildcard, a range, or a quoted key gives `Json`, or `string` for `->>`.

**Where a schema's type applies**

A schema's type reaches the column, and values read from it, when you select them straight from its table. It also carries into `json_object`, `json_array`, `json_arrayagg`, and `json_objectagg`. Anywhere else, such as through a subquery or in an expression, it's `Json`.

MySQL:

```sql
select json_object('p', payload) as wrapped,
  json_set(payload, '$.seen', true) as marked
from events
```

```ts
// Params
void
// Returns
{ wrapped: { p: { x: number; code?: string } }; marked: Json }[]
```

**An empty array or object as a default**

Over no rows, `json_arrayagg` and `json_objectagg` return `NULL`. Give them a default with `coalesce` or `ifnull`:

- **Empty defaults.** With `json_object()` or `cast('{}' as json)`, an object keeps its type. With `json_array()`, an array does.
- **Other JSON.** Without `group by`, a default that builds other JSON infers a union, and any other JSON leaves it `Json`. Under `group by`, the aggregate is never `NULL`, so any JSON default keeps its type.
- **Plain strings.** A string like `'{}'` makes the value `string`. Inside built JSON without `group by`, it's `Json`.

For example:

MySQL:

```sql
select coalesce(json_arrayagg(id), json_array()) as ids
from orders
where user_id = :user_id
```

```ts
// Params
{ user_id: Id<number, "users.id"> }
// Returns
{ ids: bigint[] }
```

**Through a `case`, `if`, or `coalesce`**

A `case`, `if`, `coalesce`, or `ifnull` whose values all build JSON infers [a union of their shapes](https://reylo.dev/docs/typescript/inference?example=json-unions). A `null` branch or a missing `else` makes it nullable. Mixing in text or a `JSON` column makes it `string` or `Json`.

MySQL:

```sql
select name,
  case
    when active then json_object('kind', 'active', 'email', email)
    else json_object('kind', 'inactive', 'since', created_at)
  end as status
from users
```

```ts
// Params
void
// Returns
{
  name: string;
  status:
    | { kind: "active"; email: string | null }
    | { kind: "inactive"; since: string };
}[]
```

**Values your query writes**

Text, numbers, booleans, and `null` you write into JSON are typed as themselves. A `DECIMAL` like `1.50` is still a `string`.

MySQL:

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
    version: 2n;
    final: true;
    orders: bigint;
  };
}
```

MySQL validates every schema as draft 4, whatever its `$schema` says. So `const`, `if`, `prefixItems` and `contains` don't narrow the type.

### Enums and sets

An `ENUM` is the union of its labels. A `SET` is a JavaScript `Set` of them. A `varchar` column limited by `check (status in ('open', 'paid'))` stays a `string`, since MySQL lets `'OPEN'` past that check. For the union, declare it `enum('open', 'paid')`.

- **Integers.** With `check (rating in (1, 2, 3))`, a column is a union of those numbers in a result. A `tinyint(1)` stays a `boolean`. A parameter written to the column is still a `number`.

- **Narrowing.** Test an `ENUM` with `=` or `in`, in a `where` or a `case` branch, and it narrows to the labels you name. A test like `role <> 'guest'` doesn't narrow it, since a stored `''` passes.

- **`SET` parameters.** A parameter written to a `SET` column, or compared with one, takes a `Set` too, or an array under [`js.codecs`](https://reylo.dev/docs/configuration#jscodecs). To send a `Set` as JSON, spread it into an array first, since JSON has no sets.

MySQL keeps a `SET`'s members once each, in the order the column declares them:

- `'c,a,a'` in a `SET('a', 'b', 'c')` column → `new Set([ "a", "c" ])`
- `''` in the same column → `new Set()`

Under `INSERT IGNORE`, or outside strict mode, MySQL stores `''` in an `ENUM` for a value it doesn't list. Calling `.run()` on such a row throws, naming the column. To read it, select `nullif(column, '')`.

### Vectors

A `VECTOR`, new in MySQL 9, comes back as a `number[]` of 32-bit floats. A vector parameter takes a `number[]`, and rejects `NaN` and infinities before the query runs. For a bulk insert, write the member as `vector(1536)` in [`::rows(…)`](https://reylo.dev/docs/typescript/inference#structured-parameters).

- `STRING_TO_VECTOR('[1, 2.5, 0.1]')` → `[1, 2.5, 0.10000000149011612]`

## Nullability

Each column can be null unless Reylo can tell it [never is](https://reylo.dev/docs?example=left-joins#inference). On MySQL:

- **The server's flags.** Reylo starts from whether MySQL reports each column `NOT NULL`. MySQL is cautious with string and date functions, most casts, and division. They stay nullable even over a `NOT NULL` column. For example, `upper(name)` can be null, though `length(name)` never is.
- **Check constraints.** A column is non-null wherever a check would fail if it were null. With `check (kind <> 'service' or name is not null)`, `name` is non-null under `where kind = 'service'`. The same goes for `check ((kind = 'service') = (name is not null))`, and for `check (kind = 'circle' and radius is not null or kind = 'square' and side is not null)`. Write the kind as a literal, since Reylo doesn't know a parameter's value. A `not enforced` check doesn't count. Columns read through a view stay nullable. So does JSON the query builds outside a `case` or `if`.
- **Case branches.** Each branch of a `case` or `if` is narrowed by its own `when`, and by every earlier `when` having failed. After `when note is null`, `note` is non-null in the `else`. A `case` with no `else` stays nullable.
- **A UUID read with `bin_to_uuid(id)`** is non-null when `id` is a `NOT NULL` column, selected or inside JSON the query builds.
- **Tests through `coalesce`, `ifnull`, and `<=>`** don't make their column non-null. Neither does a test under an `or` that tests another column.
- **`bit_and`, `bit_or`, and `bit_xor`** are never null, even over no rows. Neither are `json_arrayagg` and `json_objectagg` over a window.
- **Aggregates over non-empty groups.** Outside `with rollup`, `json_arrayagg` and `json_objectagg` are non-null whenever every group holds a row. So are `sum`, `avg`, `min`, and `max` when their argument is non-null, as columns or inside built JSON. Every group holds a row under a plain `group by`, or with no `where` over no `from` (or `from dual`). A `having` that requires a row, such as `having count(*) > 0` or `having max(x) > 0`, works too. If `having` requires a non-null value for a column expression, `sum`, `avg`, `min`, and `max` are non-null even on a nullable column. For example, `select store, sum(amt) as total from sales group by store having count(amt) > 0` infers a non-null `total`.
- **`WITH ROLLUP`** adds summary rows whose grouped columns are `NULL`, so their types include `null`. So does every JSON value the query builds outside an aggregate. A window reads those rows too, as in `json_arrayagg(id) over ()`.
- **An aggregate in a subquery that reads only the outer query's columns** aggregates the outer query, such as `count(u.name)` in `(select count(u.name) from posts)`. The outer query then returns one row, even where it reads none.
- **Testing a computed column from an outer join.** MySQL merges some derived tables, `with` queries, and views into the outer query. There, a test makes the outer-joined table non-null only if the expression is `NULL` whenever one of the table's own columns is. Expressions like `user_id + 1` and `length(title)` count. Expressions like `1 + 1`, `id is null`, and `coalesce(at, '2020-01-01')` don't. They can keep their value on unmatched rows in `where` or an inner join's `on`. An example is `where p.m is not null` over `left join (select user_id, 1 + 1 as m from posts) p`. MySQL materializes tables with `distinct`, `group by`, an aggregate, or `limit`, so tests on them still apply.
- **Testing a merged column that uses a subquery or `@variable`.** MySQL evaluates a merged column wherever it's read. So `where d.m is not null` or `having count(d.m) > 0` makes it non-null only if both reads return the same value. A test doesn't narrow a column that uses a scalar, `exists`, or `in` subquery if that subquery calls `rand()` or a non-built-in function. The same holds if the subquery reads a merged column that doesn't narrow, or a varying `with` query or view. A column reading `@x` stays nullable after a test, since the statement can change a user variable between reads. Ordinary correlated subqueries still narrow. For example, `(select title from posts p where p.user_id = u.id order by p.id desc limit 1) as latest` is non-null after `where d.latest is not null`.

To say a value is never null, write `coalesce(x, …)` or `ifnull(x, …)`. Outside the cases above, `where x is not null` works too.

## Cardinality

Reylo infers [how many rows](https://reylo.dev/docs?example=unique-keys#inference) a query returns. On MySQL:

- **A write returns nothing.** MySQL has no `returning`, so every write is `void`. So is `select … into @variable`.
- **`values row(…)`** of one row returns that row.
- **An aggregate with no `group by`** returns one row. With a `having` it returns a row or `null`.
- **A key on live rows only** takes a generated column, since MySQL has no unique index with a `where`. Declare `live_email varchar(100) as (if(deleted_at is null, email, null)) unique`. Then `where live_email = :email` returns a row or `null`, but `email = :email and deleted_at is null` returns an array.
- **A key compared with a converted value** finds one row, as in `where id = uuid_to_bin(:id)`, `where ip = inet6_aton(:ip)`, or `where token = unhex(sha2(:token, 256))`.
- **A join on text or bytes keys** finds one row when both columns have the same collation, or either is binary. With `BINARY(16)` or `CHAR(36)` keys, `… from orders o join users u on u.id = o.user_id where o.id = :id` returns a row or `null`. In a join, a unique index on part of a text column, such as `unique (url(100))`, doesn't count.
- **A key matches exactly or not at all.** It doesn't count where MySQL compares loosely:
  - under a collation it picks, as beside a `cast(… as char)` or a column with another collation
  - as doubles, such as a string beside a number, or a `float` or number MySQL computes as a double (`'1' + 0`, `cast(… as double)`) beside a `bigint`, a `decimal` over 15 digits, or a `bit` over 53 bits
  - in an outer join's `on`, or a subquery in `from` that MySQL merges onto its nullable side, for a placeholder or a literal like `1e0` beside a `bigint` or a `decimal` over 15 digits
  - on a `bit` over 53 bits, or a key a subquery in `from` computes (`coalesce(parent_id, id)`), beside a placeholder
  - on a `datetime(2)` to `datetime(6)` beside a number
  - on a `TIMESTAMP`, which two instants share when clocks go back
  - on a spatial or `JSON` column, which MySQL doesn't convert a value to
  - after a `union`, `intersect`, or `except` converts it to the other side's type or collation
  - in a join on text a subquery groups by or selects `distinct`, unless its collation is a `_0900_` one, MySQL's default
  - under `WITH ROLLUP`
- **An unnamed expression** among several columns is a type error where its text isn't an identifier, as with `count(*)`. MySQL names the column by that text, and a driver that writes values into the statement changes it. Name it with `as`.

To read a new row's id, select `last_insert_id()` in the transaction that ran the insert:

`main.ts`:

```ts
import lastInsertId from "./my_last_insert_id.sql";

await db.transaction(async (tx) => {
  // … run an insert on tx, then:
  const { id } = await tx.run(lastInsertId);
  //      ^? const id: bigint
});
```

`my_last_insert_id.sql`:

```sql
select last_insert_id() as id
```

## Parameters

Parameters are non-null by default and bound to the types inferred from how the query uses them.

### Placeholders

Write parameters as `:name`, and pass `.run()` an object with those names. MySQL's own `?` works too, with an object keyed by number: `{ 1: 42 }`. Don't mix the two in one query.

### What a parameter takes

A parameter accepts the same values `.run()` returns for its type. You can pass a row straight into the next query:

| SQL type | A parameter takes |
| --- | --- |
| `TINYINT`, `SMALLINT`, `MEDIUMINT`, `INT`, `YEAR` | `number` |
| A `BIGINT` column | `number`, `bigint`, or a string of digits |
| A `TINYINT(1)` or `BIT(1)` column | `boolean` or `number` |
| `DECIMAL` | `string` |
| `FLOAT`, `DOUBLE` | `number` |
| `CHAR`, `VARCHAR`, `TEXT` | `string` |
| An `ENUM` column | the union of its labels |
| A `SET` column | a `Set` of its labels |
| `DATE`, `DATETIME`, `TIMESTAMP`, `TIME` | `string` |
| `JSON` | any value `JSON.stringify` writes, such as a `Date` inside an object, but no `NaN` or infinity |
| `BINARY`, `VARBINARY`, `BLOB` | `Uint8Array` |
| `VECTOR` | `number[]` |

How each type comes back:

**Integers**

MySQL reports every integer parameter other than `YEAR` as a `BIGINT`. So Reylo takes the type from the column it's compared with or written to. A `YEAR` parameter is typed `YEAR` (`number` in TypeScript). Elsewhere, Reylo uses MySQL's type, as for `limit`:

MySQL:

```sql
select name
from users
where id > :after
limit :n
```

```ts
// Params
{ after: number; n: number | bigint | string }
// Returns
{ name: string }[]
```

**Dates and times**

Date and time parameters take text, never a `Date`. Drivers convert a `Date` in different time zones:

`main.ts`:

```ts
import ordersSince from "./my_orders_since.sql";

await db.run(ordersSince, { since: "2026-10-12 19:06:48" });
```

`my_orders_since.sql`:

```sql
select id from orders where placed_at > :since
```

A `BINARY`, `VARBINARY`, or `BLOB` parameter takes only a `Uint8Array`. It rejects base64 or hex text, which MySQL would store as the text's own bytes. Decode the text into a `Uint8Array` first.

In an upsert with `::rows(…)`, a binary column already holds the bytes. Write `on duplicate key update data = p.data`, without `unhex()`.

For a column with a default, whose key a row may leave out, write `on duplicate key update role = values(role)`. Reading `p.role` is a type error, since it's `NULL` in such a row and not the default.

- A JSON parameter is sent as JSON, so a string is stored as a JSON string. A `'{"a":1}'` becomes `"{\"a\":1}"`.
- A JSON parameter written to a column with a JSON Schema `CHECK` takes what the schema admits.
- MySQL reads JSON as a document only when it's written to a column, passed to a JSON function, or cast. Anywhere else, as in `json_set(doc, '$.name', :name)`, it would store the text as a string. There, the query is a type error until you cast the parameter: `:name::json`.
- Where the query takes no null for a JSON parameter, `null` is JSON's `null`. To keep `doc` when you pass `null`, write `coalesce(:doc::nullable(json), doc)`.

### Parameters that may be null

A parameter accepts `null` in two places. Such a parameter is optional in `.run()`, and leaving it out passes `null`.

**Cast to `nullable(…)`**

A cast to `nullable(type)` makes the parameter that type or `null`.

MySQL:

```sql
select id, name
from users
where role = coalesce(:role::nullable(text), role)
```

```ts
// Params
{ role?: string | null }
// Returns
{ id: Id<number, "users.id">; name: string }[]
```

**Written to a nullable column**

Written directly into a column that accepts `NULL`, with no cast. A column accepts it unless it's `NOT NULL` or a `check (… is not null)` covers it. It also refuses `NULL` if that makes a `NOT NULL` generated column `NULL`, like `nu + 1`.

MySQL:

```sql
insert into orders (user_id, total, ships_on)
values (:user_id, :total, :ships_on)
```

```ts
// Params
{
  user_id: Id<number, "users.id">;
  total: string;
  ships_on?: string | null;
}
// Returns
void
```

Any other cast sets the parameter's whole type, so `:email::text` never accepts `null`. Neither `coalesce` nor a null test makes a parameter nullable. A `nullable(…)` parameter written to a column that refuses `null` is an error.

### Casts

MySQL has no `::` casts, so Reylo turns `:p::type` into MySQL's `CAST`. It also checks your value against the type before the query runs, since `CAST` would turn a bad value into 0 or `NULL`. MySQL's own `cast(:p as …)` works too.

| You write | MySQL runs |
| --- | --- |
| `::int`, `::bigint`, `::smallint` | `CAST(? AS SIGNED)` |
| `::int unsigned` | `CAST(CAST(? AS DECIMAL(20,0)) AS UNSIGNED)` |
| `::numeric(10,2)`, `::decimal(10,2)` | `CAST(? AS DECIMAL(10,2))` |
| `::real`, `::float(1)` to `::float(24)` | `CAST(? AS FLOAT)` |
| `::double precision`, `::float`, `::float(25)` to `::float(53)` | `CAST(? AS DOUBLE)` (`::float(n)` outside 1 to 53 is refused) |
| `::text`, `::varchar(20)`, `::uuid` | `?`, typed as text, since it then takes the collation of the column it meets |
| `::date`, `::time`, `::datetime` | `CAST(? AS DATE)`, `CAST(CAST(? AS CHAR) AS TIME)`, `CAST(? AS DATETIME(6))` |
| `::json` | `CAST(? AS JSON)` |
| `::bytea`, `::blob`, `::varbinary(16)` | `CAST(? AS BINARY)` |
| `::binary(16)` | `CAST(? AS BINARY(16))` |
| `::int` in `limit` or `offset` | `?`, since MySQL takes only a bare value there |
| `::timestamptz`, `::boolean` | An error: MySQL has neither type |

The check rejects an integer out of range, a decimal with too many digits, and a date that doesn't exist.

A `json_table` text column takes the connection's collation, and each driver sets its own. Name its collation, unless the statement only returns, inserts, or counts its values, or puts them in JSON:

```sql
select u.id from users u
join json_table(:names::json, '$[*]' columns (
  name varchar(40) collate utf8mb4_0900_ai_ci path '$'
)) as j on j.name = u.name
```

Without one, the type check refuses the statement. Always name one for an `enum` or `set` column, since its labels are matched in that collation.

A `cast(… as char)` takes the connection's collation too. Prefer `::text`, which takes the column's.

## Database errors

With [`.try()`](https://reylo.dev/docs/typescript/api#try), a MySQL error comes back as `{ error }`. Its fields are the same on every driver:

| Field | What it holds |
| --- | --- |
| `errno` | The error's number, such as `1062` |
| `sqlState` | The SQLSTATE, such as `"23000"` |
| `message` | The server's message |
| `key` | On a duplicate entry, the key as the message names it, such as `users.email` |
| `constraint` | On a foreign key or a check the row fails, the constraint |
| `table` | On a foreign key the row fails, the table it belongs to |
| `column` | On a null, a missing value, or a value too long or out of range, the column |

For an error's name in MySQL's own list, read `mysqlErrors[errno]`, imported from `reylo`.

- **Names in messages.** MySQL names a key, a constraint, or a column only in its message, and Reylo reads it in English. With another `lc_messages` language, those fields are `undefined`.
- **Narrowing.** Reylo narrows the error type when the query fires no trigger and calls only MySQL's own functions. A duplicate entry names only the unique keys of the tables it writes. Other errors name only their constraints and columns. A value too long or out of range may still name any column.

## Drivers

Reylo's [client](https://reylo.dev/docs/typescript/client) for MySQL runs on `mysql2`. To use a client you already have, pass it to its adapter.

Reylo decodes its query results itself. Your client's options don't affect Reylo's queries, or the reverse. The type check reads your schema over its own connection, whatever driver your app uses.

An adapter only checks an [`AbortSignal`](https://reylo.dev/docs/typescript/api#cancellation) before sending. Running queries finish normally. Reylo's client also stops a running query.

Each example below runs this query:

```sql
select id, name, email from users where id = :id
```

### `mysql2`

Pass a pool or a connection, from `mysql2/promise` or `mysql2`:

`main.ts`:

```ts
import mysql from "mysql2/promise";
import { reylo } from "reylo/adapters/mysql2";
import getUser from "./my_get_user.sql";

const db = reylo(mysql.createPool(process.env.DATABASE_URL!));
const user = await db.run(getUser, { id: 1 });
```

Reylo runs each query through `mysql2`'s `execute()`, which prepares it first.

- Use `mysql2` 3.23.4 or later. Before it, a `TIME` fraction loses its leading zeros, so `12:00:00.05` comes back as `12:00:00.500000`.
- Calling `.run()` with a `BIT` parameter of 2^53 or more is refused before sending. The driver sends such a value as text, and MySQL can't read it into a `BIT` accurately. For larger values, pass a structured parameter such as `:rows::rows(id int not null, mask bit(64))`, or use `mariadb`, `Bun.sql`, or PlanetScale.

Some servers refuse prepared statements, such as [Cloudflare Hyperdrive](https://reylo.dev/docs/hyperdrive). There, use `reylo/adapters/mysql2-hyperdrive`. It writes the values into the statement and calls `query()`:

`main.ts`:

```ts
import { reylo } from "reylo/adapters/mysql2-hyperdrive";
```

What differs there:

- A `FLOAT` column comes back with the 6 significant digits MySQL sends as text, so `1.100000023841858` reads as `1.1`.
- A custom `queryFormat` is refused, since it would rewrite each statement. A non-ASCII value is refused where the connection or the session reads text in a charset other than UTF-8, as after `SET NAMES`.

### `mariadb`

The `mariadb` driver works with a MySQL server. The type check refuses a MariaDB server. It takes only a `mariadb://` URL, which Reylo reads as MySQL. Pass a pool or a connection, from `mariadb` or `mariadb/callback`:

`main.ts`:

```ts
import mariadb from "mariadb";
import { reylo } from "reylo/adapters/mariadb";
import getUser from "./my_get_user.sql";

const db = reylo(mariadb.createPool(process.env.DATABASE_URL!));
const user = await db.run(getUser, { id: 1 });
```

Reylo runs each query through the driver's `execute()`, which binds each value. Connect with utf8mb4. The driver writes text in the connection's charset, and stores a character that charset lacks as another. In a transaction your app opened, await every call before ending it, or use [`db.transaction()`](https://reylo.dev/docs/typescript/api#transactions).

Some servers refuse prepared statements, such as [Cloudflare Hyperdrive](https://reylo.dev/docs/hyperdrive). There, use `reylo/adapters/mariadb-hyperdrive`. Use it for `mariadb` 2 as well, which has no `execute()`:

`main.ts`:

```ts
import { reylo } from "reylo/adapters/mariadb-hyperdrive";
```

There, Reylo writes each value into the statement itself and hands the finished SQL to the driver's `query()`. Some strings read differently under `NO_BACKSLASH_ESCAPES` or `ANSI_QUOTES`. A statement with one runs only on a session whose `sql_mode` reads it as the type check's server did. This adapter also refuses:

- A non-ASCII value where the driver or the session uses a charset other than UTF-8.
- An array, or a hand-written query without `marks`.

### PlanetScale

Pass a connection, or the transaction it hands its callback:

`main.ts`:

```ts
import { connect } from "@planetscale/database";
import { reylo } from "reylo/adapters/planetscale";
import getUser from "./my_get_user.sql";

const db = reylo(connect({ url: process.env.DATABASE_URL! }));
const user = await db.run(getUser, { id: 1 });
```

Use `@planetscale/database` 1.20.2 or later. Earlier 1.x releases quote `bigint` parameters, so MySQL compares them as floats. Version 2.0 isn't supported, since it can't bind parameters.

The driver finds the placeholders itself. If the type check's server has `NO_BACKSLASH_ESCAPES` or `ANSI_QUOTES`, a statement whose strings either mode reads differently is refused. So is an array, which the driver writes as a list of values.

### `Bun.sql`

Pass the client, or a transaction, savepoint, or reserved connection taken from it:

`main.ts`:

```ts
import { SQL } from "bun";
import { reylo } from "reylo/adapters/bun-sql";
import getUser from "./my_get_user.sql";

const db = reylo(new SQL(process.env.DATABASE_URL!));
const user = await db.run(getUser, { id: 1 });
```

What Bun loses before Reylo sees the values:

- **`DATETIME`.** Its microseconds. Before Bun 1.4.4, also all-zero fractions, and `TIME` fractions.
- **`DECIMAL`.** Before Bun 1.4.4, one can come back as a `bigint`. Bun also parses JSON itself, so a `DECIMAL` or an integer past 2^53 inside JSON throws unless cast to text.
- **`VECTOR`.** Bun 1.4 can't read one at all. Select `vector_to_string(v)` instead.

### Drizzle

Pass a Drizzle connection to the `reylo()` of the driver under it: `reylo/adapters/mysql2` or `reylo/adapters/planetscale`. To join a transaction Drizzle opened, wrap its `tx`:

`main.ts`:

```ts
import { drizzle } from "drizzle-orm/mysql2";
import { reylo } from "reylo/adapters/mysql2";
import getUser from "./my_get_user.sql";

const db = drizzle(process.env.DATABASE_URL!);
const user = await reylo(db).run(getUser, { id: 1 });

await db.transaction(async (tx) => {
  await reylo(tx).run(getUser, { id: 1 });
});
```

### Knex

Pass a Knex instance over `mysql2` or `mariadb`, or a transaction or savepoint taken from it. Each query runs on a connection from the instance's pool, or on the transaction's own:

`main.ts`:

```ts
import knex from "knex";
import { reylo } from "reylo/adapters/knex";
import getUser from "./my_get_user.sql";

const db = reylo(knex({ client: "mysql2", connection: process.env.DATABASE_URL! }));
const user = await db.run(getUser, { id: 1 });
```

An abort with `{ signal }` also stops waiting for a connection from Knex's pool. Knex isn't supported through Hyperdrive. There, pass its driver's pool to `reylo/adapters/mysql2-hyperdrive` or `reylo/adapters/mariadb-hyperdrive`.

### Effect (preview)

Run a query inside an Effect with `effect(query, params)` from `reylo/effect` and `@effect/sql-mysql2`. It reads the `SqlClient` from context. Inside `sql.withTransaction()`, it runs on the active transaction:

`main.ts`:

```ts
import { Effect, Redacted } from "effect";
import { MysqlClient } from "@effect/sql-mysql2";
import { SqlClient } from "effect/sql";
import { effect } from "reylo/effect";
import getUser from "./my_get_user.sql";

const db = MysqlClient.layer({ url: Redacted.make(process.env.DATABASE_URL!) });

const program = Effect.gen(function* () {
  const user = yield* effect(getUser, { id: 1 });
  const sql = yield* SqlClient.SqlClient;
  yield* sql.withTransaction(effect(getUser, { id: 1 }));
});

await Effect.runPromise(program.pipe(Effect.provide(db)));
```

Requires Effect 4.1.6 or later. Database errors fail the Effect with `SqlError`. Refused values and row-count mismatches are defects.

## Migrations

Model your MySQL schema in `reylo/schema.sql`, catch table-copying `ALTER` statements early, and deploy from the CLI or `mysql2`:

```terminal
$ reylo migrate init
$ reylo migrate new add_bio
$ reylo migrate deploy --dry-run
```

Reylo Migrate diffs MySQL schemas, flags table-copying `ALTER` statements, and deploys in strict mode ([MySQL migrations](https://reylo.dev/docs/migrate/mysql)).

## Limits

What Reylo can't type on MySQL, and what to do instead:

| Limit | Instead |
| --- | --- |
| A `YEAR`, such as `year(d)`, that `coalesce`, `ifnull`, `if`, `case`, `greatest`, or `least` merges with a `TINYINT`. MySQL before 9.2 sends the result as a `TINYINT`, so 2026 arrives as -22. Reylo types it `tinyint`, as the server reports | Make the year a wider number first: `coalesce(year(d) + 0, ti)` |
| A `UNION` column with a `YEAR` on one side and a `TINYINT` on another. MySQL before 9.2 stores it as a `TINYINT`, so 2026 becomes 127 | Make the year a wider number in its own `select`: `select y + 0 as v … union all select ti …` |
| The labels of an `ENUM` or a `SET` read through an expression or a recursive `WITH` query. The same goes for an `ENUM` through a `UNION` with a side of another type, and a `SET` through any `UNION`. It's typed `string`, or `Set<string>` | Select the column itself where you need the union |
| The labels of an `ENUM` or a `SET` where one holds an emoji or a `?`. MySQL's catalog writes both as `?`. The column is typed `string`, or `Set<string>`, and a `SET` parameter is a `string` | Pass a `SET`'s labels joined by commas, in the order its column declares them: `'a,b'`. In a migration Reylo Migrate writes, replace each `?` with the emoji by hand |
| `in` with two or more `TIME` parameters, as in `opens in (:a, :b)`, on MySQL 8. It misses a matching row, and `not in` keeps it, when the column and the parameters have a different number of fraction digits | Cast each to the column's type: `opens in (:a::time, :b::time)`, or `::time(6)` for a `TIME(6)` |
| A time between two indexed columns, as in `:now between starts_at and ends_at`. MySQL rounds it to each column's digits, so a row can match up to half a second early or late | Cast it: `:now::datetime(6) between starts_at and ends_at` |
| A text or bytes parameter over 65,535 bytes that goes through a `union`, `distinct`, or `group by`. MySQL cuts it there without an error | Select it on its own |
| Where in a query an error is. MySQL says so only for a syntax error, by the text after it | None. For any other error, the type check marks the whole query |
| A quote (`` ` ``, `'`, or `"`) directly after a `-` or `/`, with a colon and a lowercase name in a later string or quoted name, as in ``select `price`-`discount` as `g:sale_price` from products``. The query is an error if it has a parameter. If it has none, Reylo reads the name as `g?` | Put a space around the operator: `` `price` - `discount` `` |
| An `if` or a `case` that returns a `BIT` column is typed `unknown`. MySQL sends it as the column's bytes under a `DECIMAL` type, or as a number under a `BIT` one | Make the column a number first: `if(n > 0, enabled + 0, 0)` |
| Any other `BIT` a query computes is typed `unknown`, or `Json` inside JSON: `max(mask)`, `coalesce(mask, mask)`, a subquery's, or one a view or a `WITH` query computes. MySQL sends it as bytes or as decimal digits, depending on how it runs the query | Make the column a number first: `max(mask + 0)` |
| A call of `md5`, `sha`, or `sha1` on MySQL 9.6 and later. MySQL moved them out of the server, so a component or a function of yours answers. Reylo keeps MySQL's types for it | Use `sha2`, which MySQL keeps |
| Two tables, aliases, or `WITH` queries whose names differ only in case, such as `t A` beside `t a`. MySQL tells them apart on Linux, but not on macOS or Windows. Their columns keep MySQL's own types, and their keys don't count | Name them apart by more than case |
| A fractional number such as `5.5`, passed to an integer parameter that's compared with a column. MySQL then reads the parameter as a `DOUBLE` in later runs of the same prepared statement, which rounds values past 2^53. A query, `update`, or `delete` can match or change the wrong row | Pass whole numbers only. For a threshold that may take a fractional value, write `> cast(:min as decimal(40, 20))` (takes a `string`) |
| An `ENUM` or `SET` member of a `rows(…)` or `row(…)` in a `from`, whose labels differ only in case or accents, such as `enum('m', 'M')`. MySQL reads `M` as `m` if the database's collation holds them equal | Write `character set utf8mb4 binary` after the type: `enum('m', 'M') character set utf8mb4 binary` |
| A `rows(…)` or `row(…)` member with a backslash or a double quote in its name is an error. In some `sql_mode`s, MySQL would read it from another key | Rename the member, and for an insert its column |
| A `rows(…)` or `row(…)` member with a name that starts with `reylo.` (in any case) is an error. The prefix is reserved for Reylo's own columns and tables | Rename the member, and for an insert its column |
| A constant column (a literal, `NULL`, a parameter, or an expression of constants) from a derived table, view, or `WITH` query, selected twice under two aliases with `DISTINCT` or `SQL_BUFFER_RESULT`, as in `select distinct d.kind as a, d.kind as b from (select 'x' as kind from t) as d`. MySQL before 26.10.0 (bug 120918) names both columns `b`. The row holds only `b`, but Reylo types both | Select the column once and copy it in your code |
| A query Reylo's parser can't read | None. It keeps MySQL's types, every column can be null, and it returns `Row[]`. Its JSON is `Json` |
| A query MySQL reads otherwise than Reylo's parser, by its `sql_mode` (`count (x)` without `IGNORE_SPACE`, `not` under `HIGH_NOT_PRECEDENCE`) or by a `SET_VAR` hint | None. Reylo keeps MySQL's types, every column can be null, and it has no row counts or JSON shapes |
| A `rows(…)` or `row(…)` text member read in a non-`utf8mb4` database uses that database's charset. Characters outside it raise an error | Name the charset in the member's type: `b text character set utf8mb4` |
| A `/*! … */` comment is an error, since MySQL runs it as SQL | Write it as plain SQL |
| `with … insert`, which MySQL 8.4 rejects | Put the `with` after `insert into … (…)`, as in [Bulk inserts](https://reylo.dev/docs/typescript/inference#bulk-inserts) |
| A chain of more than 2,000 operators, as in `a or b or …` or `union all`, or a query nested past 200 levels | None. Reylo falls back to MySQL's own types, with any number of rows and every column nullable. The query's hover says why |
| A statement other than a query, such as `create index` or `show tables` | None. It returns nothing, or rows whose columns are all nullable, as MySQL reports |
| `explain` and `call`, whose rows MySQL describes only once they run | None. Each is an error |
| A file of several statements, such as a migration | Put each statement in a file of its own |
| A change to any database the type check's account can see makes Reylo analyze your queries again, since a query can read another database | Grant that account only the databases your queries read |
| Rows loaded by `import tablespace`, or by `exchange partition` on a server without the [fix in MySQL 8.4.13](https://dev.mysql.com/doc/relnotes/mysql/8.4/en/news-8-4-13.html). MySQL doesn't test a `check` on them, but still reports it as enforced. A type read from the check can be wrong for them | Look for them with the check's own condition: `select * from t where json_schema_valid('{…}', doc) is false` |
| Rows already in a table when a column its `check` reads changes collation. MySQL doesn't test them again, so a column the check makes non-null can still hold a `NULL` | Look for them the same way: `select id from tokens where (kind <> 'service' or name is not null) is false` |
