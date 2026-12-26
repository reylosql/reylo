# ClickHouse (preview)

> Infer TypeScript types directly from ClickHouse SQL queries. Covers setup, clients, data types, nullability, cardinality, parameters, writes and limits.

[Reylo](https://reylo.dev/) infers TypeScript types for ClickHouse SQL queries directly from your live server:

| | |
| --- | --- |
| ClickHouse versions | 25.11 or later |
| Connection | `clickhouse+http://` or `clickhouse+https://` in `DATABASE_URL` or [`direct_url`](https://reylo.dev/docs/configuration#direct_url) |
| Client | `@clickhouse/client` or `@clickhouse/client-web` ([Client](https://reylo.dev/docs/clickhouse#client)) |
| Type checking | Reylo queries ClickHouse directly over HTTP, requiring no client package at build time |
| Example | [clickhouse](https://github.com/reylosql/reylo/tree/release/examples/clickhouse), a Node app on `@clickhouse/client` with a lookup, join, insert and delete |

The examples on this page use this schema:

**View the schema behind the examples**

```sql
CREATE TABLE users (
  id UInt64,
  name String,
  email Nullable(String),
  role Enum8('admin' = 1, 'member' = 2),
  tags Array(String),
  created_at DateTime64(3, 'UTC')
) ENGINE = MergeTree ORDER BY id;

CREATE TABLE orders (
  id UInt64,
  user_id UInt64,
  total Decimal(12, 2),
  placed_at DateTime64(3, 'UTC'),
  ships_on Nullable(Date),
  items Array(Tuple(sku String, quantity UInt32)),
  attributes Map(String, String),
  CONSTRAINT total_is_positive CHECK total >= 0
) ENGINE = MergeTree ORDER BY (user_id, id);
```

## Connection

Point Reylo at ClickHouse's HTTP interface by prefixing the URL with `clickhouse+`:

`.env`:

```sh
# local HTTP
DATABASE_URL="clickhouse+http://default:secret@localhost:8123/app"

# ClickHouse Cloud (HTTPS)
DATABASE_URL="clickhouse+https://default:secret@abc123.us-east-1.aws.clickhouse.cloud:8443/default"
```

Drop the `clickhouse+` prefix when passing the URL to `@clickhouse/client`. Add query parameters to configure the type-check session:

| URL parameter | Effect |
| --- | --- |
| `clickhouse_setting_<name>=` or `ch_<name>=` | Sets a session setting, such as `ch_join_use_nulls=1` |
| `role=` | Sets the role for type checking (pass roles as client options at runtime instead) |
| `access_token=` | Sends a bearer token instead of a username and password |
| `http_header_<name>=` | Sends a custom HTTP header on every request |
| `pathname=` | Prepends a base path when ClickHouse sits behind a proxy |

A read-only user with `readonly = 2` can type-check `SELECT`, `DELETE`, and `UPDATE` statements. Users with `readonly = 1` are refused on queries that read tables, because type checking changes query settings. Checking an `INSERT` requires insert privileges, because ClickHouse builds an insert pipeline to validate it.

Behind a load balancer, the type check keeps an analysis only once every replica that answered it has shown the schema it was made for. It tells replicas apart by their `display_name`, the host's name by default, so give each replica its own. It types faster where a connection stays on one replica, as with ClickHouse Cloud's [replica-aware routing](https://clickhouse.com/docs/products/cloud/features/infrastructure/replica-aware-routing), which its requests ask for.

## Client

Reylo executes queries on your app's own client. Use `@clickhouse/client` in Node.js, or `@clickhouse/client-web` in browsers and edge runtimes:

`main.ts`:

```ts
import { createClient } from "@clickhouse/client";
import { reylo } from "reylo/adapters/clickhouse";
import getUser from "./ch_get_user.sql";

const db = reylo(createClient({ url: process.env.CLICKHOUSE_URL }));

const user = await db.run(getUser, { id: 1 });
```

How Reylo uses your client:

- Reylo decodes binary results directly, ignoring your client's JSON and format settings without mutating them.
- Parameters travel as native ClickHouse query parameters and are never interpolated into SQL text.
- Your client's session settings apply to Reylo queries too. Reylo adds only the output format and parameters, which read-only users may send.
- ClickHouse has no multi-statement transactions, so each query runs on its own.
- Passing [`{ signal }`](https://reylo.dev/docs/typescript/api#cancellation) cancels running `.readOnly` queries by aborting the request and running `KILL QUERY` by query ID. A query that finishes first resolves. Writes check the signal before sending and run to completion, since ClickHouse keeps partial writes.
- A `SELECT` isn't `.readOnly` when it calls a stateful or executable function (`generateSerialID()`, AI functions, or executable UDFs) or reads outside ClickHouse. That includes `file()`, external table functions like `url()` and `s3()`, external or `Executable` table engines, and views over them.

## Where types come from

Reylo asks your live ClickHouse server to [`DESCRIBE`](https://clickhouse.com/docs/sql-reference/statements/describe-table) each query and reads every column's exact type without executing it. ClickHouse evaluates scalar subqueries during `DESCRIBE`, so Reylo also describes queries with every table treated as empty. Each column takes whichever type holds both results, or `unknown` if neither does.

Each type-check request times out after 60 seconds, with no setting to change it. If a slow scalar subquery hits that limit, only that file fails while the rest still type-check. Make the subquery read fewer rows, or type-check against a database with the same schema and less data.

ClickHouse folds constant calls during type checking. Reylo types executable, WebAssembly and AI functions only when an argument cannot fold to a constant. In a statement, use ClickHouse's built-in `materialize(…)`:

```sql
-- refused: requires materialize(...)
select summarize(name) from users
select summarize({text:String})

-- accepted: materialize defers the call to query execution
select summarize(materialize(name)) from users
select summarize(materialize({text:String}))
```

Where the rule relaxes or stays strict:

- **Table column expressions.** Inside a `DEFAULT`, `MATERIALIZED` or `ALIAS` expression, a stored column of that table already counts. So `MATERIALIZED aiEmbed(body)` needs no `materialize(…)`, while constant arguments there are still refused. Stored means a regular, `DEFAULT` or `MATERIALIZED` column, not `ALIAS` or `EPHEMERAL`.
- **Always refused.** Scalar subqueries, `EXISTS`, lambdas and SQL function arguments refuse those calls even with `materialize(…)`. Reylo also refuses `generateSerialID()` in a scalar subquery, `Executable` or `ExecutablePool` tables, and `executable()` or `eval()`.
- **Indirect definitions.** The same checks reach views, SQL functions, `ALIAS` columns and write defaults.
- **Metadata errors.** A failed, denied or incomplete metadata query stops the type check instead of passing unchecked. That differs from a successful response omitting objects the account can't list.

ClickHouse's type system determines nullability directly: a column can be null only when typed `Nullable` or `Variant`. Reylo infers row cardinality separately using [`EXPLAIN QUERY TREE`](https://clickhouse.com/docs/sql-reference/statements/explain).

## Data types

Each ClickHouse type maps to one TypeScript type:

| SQL type | TypeScript | Value returned by `.run()` |
| --- | --- | --- |
| `Int8`, `Int16`, `Int32`, `UInt8`, `UInt16`, `UInt32` | `number` | `2026` |
| `Int64` to `Int256`, `UInt64` to `UInt256`, `count()` | `bigint` | `9007199254740993n` |
| `Float32`, `Float64`, `BFloat16` | `number` | `1.5` |
| `Decimal` | `string` | `"12.5"` |
| `Bool` | `boolean` | `true` |
| `String`, `FixedString` | `string` | `"Ada"` |
| `UUID` | `string` | `"6f9619ff-8b86-d011-b42d-00c04fc964ff"` |
| `IPv4`, `IPv6` | `string` | `"203.0.113.7"` |
| `Date`, `Date32` | `string` | `"2026-10-20"` |
| `DateTime`, `DateTime64` | `string` (UTC instant) | `"2026-10-20T08:00:00.123Z"` |
| `Enum8`, `Enum16` | union of labels | `"admin"` |
| `Array(T)` | array of `T` | `["a", "b"]` |
| `Tuple(T1, T2)` | tuple | `[1, "a"]` |
| `Tuple(x T1, y T2)` (named tuple) | object | `{ x: 1, y: "a" }` |
| `Map(K, V)` | array of `{ key, value }` pairs (keys can repeat) | `[{ key: "color", value: "red" }]` |
| `Nested(…)` | array of objects | `[{ sku: "A1", quantity: 2 }]` |
| `Nullable(T)` | `T \| null` | `null` |
| `LowCardinality(T)` | type of `T` | `"pro"` |
| `Variant(T1, T2)` | union of member types or `null` | `7` |
| `Point`, `Ring`, `Polygon` and other geometric types | corresponding tuples and arrays | `[1.5, 2.5]` |

See how these types come back from a query:

`main.ts`:

```ts
import getOrder from "./ch_get_order.sql";

const order = await db.run(getOrder, { id: 1 });
//    ^? const order: {
//           id: bigint;
//           total: string;
//           placed_at: string;
//           ships_on: string | null;
//           items: {
//               sku: string;
//               quantity: number;
//           }[];
//           attributes: {
//               key: string;
//               value: string;
//           }[];
//       } | null
```

`ch_get_order.sql`:

```sql
SELECT id, total, placed_at, ships_on, items, attributes
FROM orders
WHERE id = {id:UInt64}
LIMIT 1
```

Reylo reads every result in `RowBinaryWithNamesAndTypes` format, regardless of your client's JSON settings. A `UInt64` past 2^53 keeps every digit as a `bigint`, and `Float64` preserves `NaN` and `Infinity`.

Values reflect ClickHouse's binary representation: `0.1` stored in a `Float32` reads as `0.10000000149011612`. A `FixedString(4)` holding `ab` reads as `"ab\0\0"`, preserving ClickHouse's trailing null bytes.

### Decimals

Decimal columns come back as exact strings without trailing zeros:

`main.ts`:

```ts
import totals from "./ch_totals.sql";

const sums = await db.run(totals);
//    ^? const sums: {
//           user_id: bigint;
//           spent: string;
//           orders: bigint;
//       }[]
```

`ch_totals.sql`:

```sql
SELECT user_id, sum(total) AS spent, count() AS orders
FROM orders
GROUP BY user_id
```

### Dates and times

A `DateTime` or `DateTime64` comes back as a UTC ISO 8601 string, regardless of the column's time zone. A `Date` or `Date32` returns an ISO date string:

`main.ts`:

```ts
import recentOrders from "./ch_recent_orders.sql";

const recent = await db.run(recentOrders, { since: "2026-10-01T00:00:00Z" });
//    ^? const recent: {
//           id: bigint;
//           placed_at: string;
//           ships_on: string | null;
//       }[]
```

`ch_recent_orders.sql`:

```sql
SELECT id, placed_at, ships_on
FROM orders
WHERE placed_at >= {since:DateTime64(3, 'UTC')}
```

Fractional seconds match the column's scale. On ClickHouse 26.8 and later, `Date32` results can hold years `0000` to `9999`. From 26.7, `DateTime64` holds `0000` to `9999` at precision 7 or less, `0000` to `4892-10-07` at precision 8, and `1677-09-21` to `2262-04-11` at precision 9. Calling `.run()` returns those dates as stored. Pass timestamp parameters in the same format with `Z` or an offset, since Reylo rejects zoneless timestamps.

### Unsupported types

Selecting one of these types raises a type-check error suggesting an alternative:

| SQL type | Instead |
| --- | --- |
| `JSON`, `Dynamic` | `toJSONString(x)`, or extract a typed path like `x.price::Float64` |
| `AggregateFunction` | `finalizeAggregation(x)` or an aggregate with `-Merge` |
| Intervals, `Time`, `Time64` | `toString(x)` or `toInt64(x)` |

ClickHouse has no JSON Schema check, so give each value you read out of a `JSON` column a type, as in `x.price::Float64`.

ClickHouse has no JSON array or object aggregates. Its `groupArray()` returns a native array, and `Map(K, V)` holds key-value data. Reylo represents maps as `{ key, value }` pairs because keys can repeat, while `toJSONString()` returns plain text.

## Nullability

A column can be null only when ClickHouse types it as `Nullable` or `Variant`. ClickHouse uses default values instead of `NULL` in several places where other SQL databases don't:

- **A `LEFT JOIN`'s missing row** fills non-nullable columns with default values like `0` or `''`. Enable `join_use_nulls` to make them `Nullable` instead (arrays and maps stay empty).
- **An aggregate over no rows** like `max(total)` returns the type's default value. Use its `-OrNull` combinator (`maxOrNull(total)`) to return `NULL`.
- **A scalar subquery** is also described with empty tables. Any `NULL` from an empty table stays nullable even when your dev database has rows.

A `check` changes no column's type or nullability, since ClickHouse tests it on inserts alone. An `alter table … update` can break it.

A default left join returns non-null columns from the joined table:

`main.ts`:

```ts
import usersWithOrders from "./ch_users_with_orders.sql";

const rows = await db.run(usersWithOrders);
//    ^? const rows: {
//           name: string;
//           email: string | null;
//           total: string;
//           ships_on: string | null;
//       }[]
```

`ch_users_with_orders.sql`:

```sql
SELECT u.name, u.email, o.total, o.ships_on
FROM users u
LEFT JOIN orders o ON o.user_id = u.id
```

Put type-changing settings like `join_use_nulls` or `group_by_use_nulls` in the query's `SETTINGS` clause so type checking and runtime agree:

`main.ts`:

```ts
import usersWithOrders from "./ch_users_with_orders_nulls.sql";

const rows = await db.run(usersWithOrders);
//    ^? const rows: {
//           name: string;
//           total: string | null;
//       }[]
```

`ch_users_with_orders_nulls.sql`:

```sql
SELECT u.name, o.total
FROM users u
LEFT JOIN orders o ON o.user_id = u.id
SETTINGS join_use_nulls = 1
```

Settings on a shared user profile apply to both connections too. At runtime, `.run()` accepts any column type whose values fit the build's type and returns them as the build's type. On any other type, it throws before returning rows. That usually means a different session setting or a schema change.

## Cardinality

Reylo infers how many rows a query returns from its aggregates and `LIMIT`:

- **An aggregate without `GROUP BY`** returns exactly one row. ClickHouse can fold an aggregate away inside `if`, a `CASE` branch or later `WHEN`, or an `AND`, where a parameter, a subquery's answer or a value the server computes, such as `now()`, can settle it. When a query's only aggregates sit there, Reylo types it as an array if ClickHouse can analyze every branch. If an untaken branch fails analysis, ClickHouse keeps only the taken branch, so Reylo types the [branch its type check takes](https://reylo.dev/docs/clickhouse#types-and-queries). Aggregates in an `if`'s condition, a `CASE`'s first `WHEN`, or outside those expressions still return one row.
- **A query without `FROM`** returns exactly one row, as `SELECT now() AS at` does. A `WHERE` makes it `Row | null`, and an `arrayJoin` makes it an array.
- **A literal `LIMIT 1`** returns at most one row (`Row | null`).
- **Everything else** returns an array (`Row[]`). ClickHouse does not enforce primary-key uniqueness, so add `LIMIT 1` for single-row lookups.

Compare a key lookup with an aggregate:

`main.ts`:

```ts
import getUser from "./ch_get_user.sql";
import orderStats from "./ch_stats.sql";

const user = await db.run(getUser, { id: 1 });
//    ^? const user: {
//           id: bigint;
//           name: string;
//           email: string | null;
//       } | null

const stats = await db.run(orderStats, { user: 1 });
//    ^? const stats: {
//           orders: bigint;
//           largest: string;
//       }
```

`ch_get_user.sql`:

```sql
SELECT id, name, email
FROM users
WHERE id = {id:UInt64}
LIMIT 1
```

`ch_stats.sql`:

```sql
SELECT count() AS orders, max(total) AS largest
FROM orders
WHERE user_id = {user:UInt64}
```

An aggregate without `GROUP BY`, or a query without `FROM`, becomes `Row | null` when a clause or setting can drop its row:

| Source | What can drop the row |
| --- | --- |
| Query clauses | `HAVING`, `QUALIFY`, `OFFSET`, `LIMIT BY`, `WITH TIES`, or a `LIMIT` of `0` or a parameter |
| Session settings | `limit`, `offset`, `empty_result_for_aggregation_by_empty_set`, `additional_result_filter` |

## Parameters

ClickHouse requires every parameter to declare its type in SQL, and Reylo validates inputs against those types before sending.

### Placeholders

Write parameters in ClickHouse's `{name:Type}` syntax and pass an object with those keys to `.run()`:

`ch_by_email.sql`:

```sql
SELECT id, name FROM users WHERE email = {email:String}
```

You can also use Reylo's `:name::Type` syntax, as long as each file uses only one style. Repeated parameter names must declare the same type:

`ch_by_email_cast.sql`:

```sql
SELECT id, name FROM users WHERE email = :email::String
```

Any ClickHouse type alias works, such as `int` for `Int32` or `text` for `String`.

### Accepted values

Parameters accept the same TypeScript types that `.run()` returns:

| SQL type | Parameter type |
| --- | --- |
| `Int8` to `Int32`, `UInt8` to `UInt32` | `number` |
| `Int64` to `Int256`, `UInt64` to `UInt256` | `number \| bigint` |
| `Float32`, `Float64`, `BFloat16` | `number` |
| `Decimal` | `string` |
| `Bool` | `boolean` |
| `String`, `FixedString`, `UUID`, `IPv4`, `IPv6` | `string` |
| `Date`, `Date32`, `DateTime`, `DateTime64` | `string` |
| `Enum8`, `Enum16` | union of labels |
| `Array(T)` | array of `T` |
| `Tuple(…)` | tuple, or object for a named tuple |
| `Map(K, V)` | array of `{ key, value }` pairs |
| `Nullable(T)` | `T \| null` (may be omitted) |

Passing arrays as parameters:

`main.ts`:

```ts
import usersIn from "./ch_users_in.sql";

const users = await db.run(usersIn, { ids: [1, 2, 3n], roles: ["admin"] });
//    ^? const users: {
//           id: bigint;
//           name: string;
//           role: "admin" | "member";
//       }[]
```

`ch_users_in.sql`:

```sql
SELECT id, name, role
FROM users
WHERE id IN {ids:Array(UInt64)}
  AND role IN {roles:Array(Enum8('admin' = 1, 'member' = 2))}
```

Reylo validates every value before sending the query, preventing silent ClickHouse overflows like `300` wrapping to `44` in a `UInt8`. These invalid inputs throw and name the parameter:

- Numbers outside the SQL type's range
- A `number` past 2^53 - 1 for 64-bit or wider integers, where you must pass a `bigint`
- Decimals with more digits than the type holds
- Dates or timestamps outside the type's range, including `1970-01-01` to `2149-06-06` for `Date`. Parameters for `Date32` and `DateTime64` stay within `1900-01-01` to `2299-12-31` (to `2262-04-11` for `DateTime64(9)`). Older servers read wider dates as another date without error.
- Invalid calendar dates like February 30
- Strings containing unpaired UTF-16 surrogates
- Named tuples with missing or extra keys
- Any `null` or sparse array hole for a non-`Nullable` type

### Constant positions

ClickHouse substitutes parameters before planning, so some functions read a parameter as part of the output type. Reylo refuses parameters in positions that change result types:

| Function | Type-affecting argument |
| --- | --- |
| `toDateTime64` | scale |
| `CAST` | target type name |
| `tupleElement` | element index or name |

Passing the scale to `toDateTime64` fails type checking:

`ch_rounded.sql`:

```sql
SELECT toDateTime64(placed_at, {scale:UInt8}) AS placed
FROM orders
```

```text
ch_rounded.sql:1:32 - error reylo10: ClickHouse reads {scale:UInt8} as a constant here, and the result's types change with its value: column 1 (placed) has the type DateTime64(1, 'UTC') with 1 and DateTime64(2, 'UTC') with 2. Write the value in the statement.
```

Parameters work in constant positions that never change result types:

- A `LIMIT` count
- The right side of an `IN` list
- The format of `formatDateTime`
- The unit of `dateDiff`
- The time zone of `toTimeZone`
- An aggregate's own parameter

Reylo verifies this by describing the query with multiple probe values:

`main.ts`:

```ts
import spentBy from "./ch_spent_by.sql";

const spent = await db.run(spentBy, { format: "%Y-%m", level: 0.9 });
//    ^? const spent: {
//           period: string;
//           typical: number;
//       }[]
```

`ch_spent_by.sql`:

```sql
SELECT formatDateTime(placed_at, {format:String}) AS period,
  quantile({level:Float64})(toFloat64(total)) AS typical
FROM orders
GROUP BY period
```

ClickHouse evaluates constant expressions during analysis, so Reylo probes `String` parameters with common formats like dates and time zones. If ClickHouse rejects those probes, declare the parameter with its target type directly:

`ch_since.sql`:

```sql
SELECT id, total
FROM orders
WHERE placed_at >= {since:DateTime64(3, 'UTC')}
```

Parameters typed as `Identifier` represent table or column names and are always refused. Write those names directly in the query.

## Writes

Insert, update and delete statements return `void` and type-check their parameters against the target table's columns.

### Inserts, updates and deletes

Run writes through `.run()` just like reads:

`main.ts`:

```ts
import addOrder from "./ch_add_order.sql";

await db.run(addOrder, { id: 7, user: 1, total: "12.50" });
```

`ch_add_order.sql`:

```sql
INSERT INTO orders (id, user_id, total, placed_at)
VALUES ({id:UInt64}, {user:UInt64}, {total:Decimal(12, 2)}, now64(3))
```

ClickHouse validates every write during type checking without modifying data:

- **An `INSERT`** builds its insert pipeline and checks every `VALUES` row as a `SELECT`. Missing tables, unknown columns and incompatible values fail the type check.
- **A `DELETE` or `UPDATE`** checks both the filter and assigned values as a `SELECT`, including `ALTER TABLE … UPDATE` and `ALTER TABLE … DELETE`.

### Column types and casts

ClickHouse silently coerces mismatched write values, such as storing `300` as `44` in a `UInt8` column. Reylo rejects parameters whose types the target column cannot hold without loss:

`ch_add_wide.sql`:

```sql
INSERT INTO orders (id, user_id, total, placed_at)
VALUES ({id:UInt64}, {user:UInt64}, {total:Decimal(18, 4)}, now64(3))
```

```text
ch_add_wide.sql:2:37 - error reylo10: {total:Decimal(18, 4)} is written as it is to the column total, of the type Decimal(12, 2). ClickHouse converts a value of another type to the column's, and changes one the column cannot hold without an error. Declare the parameter as the column's type, {total:Decimal(12, 2)}.
```

Expressions computed from parameters are checked by the type ClickHouse infers for them:

`ch_add_taxed.sql`:

```sql
INSERT INTO orders (id, user_id, total, placed_at)
VALUES ({id:UInt64}, {user:UInt64}, {total:Decimal(12, 2)} * 1.2, now64(3))
```

```text
ch_add_taxed.sql:2:37 - error reylo10: {total:Decimal(12, 2)} is in a value of the type Float64 that is written to the column total, of the type Decimal(12, 2). ClickHouse converts a value of another type to the column's, and changes one the column cannot hold without an error. Convert the value in the statement, as CAST(… AS Decimal(12, 2)) does.
```

A sum or product produces a wider type than its operands, and passes when the column accepts each operand's type:

`ch_add_scaled.sql`:

```sql
INSERT INTO orders (id, user_id, total, placed_at)
VALUES ({id:UInt64}, {user:UInt64}, {total:Decimal(12, 2)} * {rate:Decimal(12, 2)}, now64(3))
```

These checks apply to `VALUES`, `INSERT … SELECT` and `UPDATE` assignments. A column accepts its exact type plus lossless widenings:

- Narrower integers into wider ones, such as `UInt8` into `UInt64`
- Integers into floats or decimals that represent them exactly, such as `UInt32` into `Float64`
- A `Float32` into `Float64`, and decimals with no extra digits on either side of the point
- A `Bool` into integer columns, and `Date` into `Date32`
- A `DateTime` into `DateTime64`, and `DateTime64` into finer scales short of nanoseconds
- Enums whose labels match the target enum at the same numeric values
- Non-nullable types into `Nullable` columns
- Any type into a `Dynamic` column

Cast explicitly in SQL when writing from another type:

`ch_add_placed.sql`:

```sql
INSERT INTO orders (id, user_id, total, placed_at)
VALUES ({id:UInt64}, {user:UInt64}, {total:Decimal(12, 2)}, {placed:String}::DateTime64(3, 'UTC'))
```

Enum columns accept conditional expressions when every branch returns a valid label:

`ch_set_role.sql`:

```sql
UPDATE users SET role = if({admin:Bool}, 'admin', 'member')
WHERE id = {id:UInt64}
```

### Bulk inserts

Pass an array of tuples with `arrayJoin` to insert many rows in one typed query:

`ch_add_orders.sql`:

```sql
INSERT INTO orders (id, user_id, total, placed_at)
SELECT row.1, row.2, row.3, now64(3)
FROM (SELECT arrayJoin({rows:Array(Tuple(UInt64, UInt64, Decimal(12, 2)))}) AS row)
```

Queries using `INSERT … FORMAT` read rows from the HTTP request body, which typed queries do not support. Use your client's `insert()` method for bulk loads.

## Database errors

Use [`.try()`](https://reylo.dev/docs/typescript/api#try) to catch ClickHouse server errors as a typed `{ error }` object:

| Field | Contents |
| --- | --- |
| `number` | Numeric error code, such as `469`: its name is `clickhouseErrors[number]`, imported from `reylo` |
| `message` | Server error message |

Catching a constraint violation on insert:

`main.ts`:

```ts
import addOrder from "./ch_add_order.sql";

const result = await db.try(addOrder, { id: 8, user: 1, total: "-1" });
// VIOLATED_CONSTRAINT
if (result.error?.number === 469) {
  result.error.message;
  //           ^? message: string
}
```

ClickHouse can stream initial rows and fail on a later row mid-response. Reylo reads the trailing exception marker so `.run()` throws and `.try()` returns the error instead of partial results.

## Migrations

[Reylo Migrate](https://reylo.dev/docs/migrate) does not support ClickHouse yet. Keep managing your schema with your current tool, and Reylo will type-check against whatever schema the server holds.

## Limits

ClickHouse features Reylo cannot type directly, along with what to do instead.

### Types and queries

These column types and statement forms require an explicit projection or your raw client:

| Limit | Workaround |
| --- | --- |
| `JSON`, `Dynamic`, `AggregateFunction`, intervals, `Time` or `Time64` columns | Select a supported type ([Unsupported types](https://reylo.dev/docs/clickhouse#unread-types)) |
| Non-UTF-8 bytes in `String` or `FixedString` columns, such as hashes | Encode as text with `hex(x)` or `base64Encode(x)` |
| Empty tuples returned by `tuple()` | Omit them from the `SELECT` list |
| Unnamed expression columns beside other columns, like `count()` | Add an alias: `count() AS orders` |
| Columns whose type changes from a scalar subquery over a table function (`merge()`, `remote()`, `cluster()`, `s3()`, or `url()`), or a type argument set by a scalar subquery (such as a `toDecimal64` scale) | Cast the column explicitly, such as `CAST(… AS Decimal(18, 4))` |
| An `if` or `CASE` settled by a parameter, subquery or `now()` when another branch fails analysis (a `CAST` that fails or a multi-row scalar subquery): ClickHouse keeps only the branch it takes, so Reylo types the branch its type check takes, and other values, rows or times can change column types, nullability or row counts | Write every branch so ClickHouse can analyze it |
| `WITH TOTALS` and the `extremes` setting | Use `WITH ROLLUP` or a second query |
| Statements setting `additional_table_filters` in a `SETTINGS` clause | Set `additional_table_filters` on the user's profile instead |
| Statements outside `SELECT`, `INSERT`, `DELETE` and `UPDATE` (such as `CREATE TABLE` or `SHOW TABLES`) | Run them directly on your client |

### Parameters

These parameter forms are refused or require explicit typing:

| Limit | Workaround |
| --- | --- |
| Bare `:name` placeholders without a type | Declare `{name:Type}` or `:name::Type` |
| Parameters that change result types, partition IDs, `Identifier` or `Variant` parameters | Inline the literal or declare a concrete single type |
| `DateTime64` parameters in the second before 1970 without an explicit UTC zone | Include the zone, as `DateTime64(3, 'UTC')` |
| Serialized parameter values over 128 KiB (such as huge arrays) | Send smaller batches or raise `http_max_field_value_size` |
| Expressions using a parameter ClickHouse reads as a constant (like a `toDateTime64` scale) | Cast explicitly in SQL, such as `CAST(… AS DateTime64(3))` |
| Parameters passed to parameterized views | Declare the parameter with the view's exact type |

### Writes

These write forms are restricted or checked only at runtime:

| Limit | Workaround |
| --- | --- |
| `INSERT … FORMAT` reading rows from the request body | Use parameterized `VALUES` or your client's `insert()` |
| Quoted identifiers containing escapes or control characters, such as `` `a\x41` `` | Write the identifier without escapes |
| `VALUES` rows past the 32nd, or rows using `DEFAULT` or braced map literals | Parameterized values still check against columns; remaining values check at runtime |
| Parameters inside braced map literals in `VALUES`, like `{'k': {v:UInt8}}` | Write `map('k', {v:UInt8})` instead |
| Parameterized values in `INSERT` with `*` or `COLUMNS(…)` column lists | List the target columns explicitly |
| Parameterized inserts into table functions | Insert into a table directly |
| Bare or parenthesized parameters in `VALUES` targeting a `Dynamic` column | Wrap in `CAST(…, 'Dynamic')` or use `INSERT … SELECT` |
| `String` parameters to a `Dynamic` column with `cast_string_to_dynamic_use_inference` enabled | Turn off `cast_string_to_dynamic_use_inference` |
| `String` parameters written to a multi-type `Variant` column | Cast through `Variant(String)`: `CAST(CAST({v:String} AS Variant(String)) AS Variant(String, UInt64))` |
| Runtime-only write failures, like updating a key column or an engine without `UPDATE` | Checked at runtime only, since type checking runs no writes |
| `ALTER TABLE` statements with multiple commands | Split into one statement per command |

### Server and connection

These server settings, TLS setups and versions are not supported:

| Limit | Workaround |
| --- | --- |
| A `SETTINGS` clause setting `default_format` | Remove it so Reylo can request its binary format |
| A `SETTINGS` clause that sets `limit` or `offset`, which ClickHouse drops from its query tree | Write `LIMIT` and `OFFSET` in the query instead |
| `clickhouse+https://` servers with self-signed or private certificates | None: type checking verifies certificates against Mozilla's roots |
| Servers before 25.11, or proxies stripping `X-ClickHouse-Exception-Tag` | None: type checking stops on older servers and `.run()` refuses the response |
| A proxy that drops the `X-ClickHouse-Server-Display-Name` header, which tells replicas apart | None: the type check keeps no analysis in `reylo/.cache/` |

### Executable code

Type checking can still run executable code in four indirect setups Reylo cannot see:

- **Indirect table wrappers.** Scalar subqueries can reach an `Executable` table through wrapper engines like `Merge`, `Buffer` or `Alias`. Table functions like `merge()` and `loop()`, or `remote()` and `cluster()`, do the same. A plain `FROM` runs nothing, so keep `Executable` tables out of wrapped scalar subqueries.
- **Queries in text.** SQL inside `additional_result_filter` in `SETTINGS` isn't inspected. Neither is a `url()` call hitting ClickHouse's own HTTP interface with a query. Avoid embedded queries in settings or loopback URLs, or check without executable code behind them.
- **Direct dictionaries.** A `DIRECT`-layout dictionary backed by an `Executable` table runs on check for a constant or parameter key. Wrap the key in `materialize(key)`, or avoid `Executable` sources on `DIRECT` dictionaries.
- **Unseen views.** A `SQL SECURITY DEFINER` view can hide tables the type-check user can't list. A newly created view can also stay unseen while Reylo's ~5-second schema cache is fresh. Grant metadata access to the type-check user, or wait a few seconds after creating a view.
