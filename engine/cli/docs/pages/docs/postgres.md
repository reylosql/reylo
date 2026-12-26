# Postgres

> How Reylo infers types from SQL queries on Postgres. Each column's type in TypeScript and Rust, null values, row counts, parameters, drivers and limits.

[Reylo](https://reylo.dev/) is an engine that infers the types of SQL queries from your live database, for TypeScript and Rust.

| | |
| --- | --- |
| Postgres versions | 14 to 19 |
| Connection | A `postgres://` URL in `DATABASE_URL` or [`direct_url`](https://reylo.dev/docs/configuration#direct_url), and nothing else: Reylo never reads `PGHOST`, `PGPASSWORD` or the other PG variables, and refuses a URL that leaves out a host, port, user, database or `options` one of them sets. Connect directly or through a pooler in session mode, not one in transaction mode such as PgBouncer's. |
| Drivers | In TypeScript, postgres.js, `pg`, `pg-promise`, `Bun.sql`, PGlite, Neon, `@vercel/postgres`, Slonik and Drizzle Postgres, Drizzle over `pg`, postgres.js, Neon, PGlite, `Bun.sql` or Drizzle Postgres, Knex over `pg`, and Effect over `@effect/sql-pg` ([Drivers](https://reylo.dev/docs/postgres#drivers)); in Rust, sqlx |
| Type checking | Reylo's engine connects to Postgres itself, so your project needs no driver for it |
| Migrations | Declarative `schema.sql` diffing, non-blocking indexes and constraints, shadow-DB dry runs, and programmatic `migrate(client)` ([Postgres migrations](https://reylo.dev/docs/migrate/postgres)) |

```sql
create extension if not exists pg_jsonschema;

create type user_role as enum ('admin', 'member');
create domain amount as numeric(12, 2) check (value >= 0);

create table users (
  id serial primary key,
  name text not null,
  email text unique,
  role user_role not null default 'member',
  tags text[] not null default '{}' check (array_position(tags, null) is null),
  created_at timestamptz not null default now()
);
create unique index users_email_lower on users (lower(email));

create table orders (
  id bigserial primary key,
  user_id integer not null references users (id),
  total amount not null,
  paid boolean not null default false,
  placed_at timestamptz not null default now(),
  ships_on date,
  receipt bytea
);

create table events (
  id bigserial primary key,
  kind text not null check (kind in ('click', 'key')),
  payload jsonb not null check (jsonb_matches_schema('{
    "type": "object",
    "properties": {
      "x": { "type": "integer" },
      "y": { "type": "integer" },
      "code": { "type": "string" }
    }
  }', payload)),
  at timestamp not null default localtimestamp
);
```

## Where types come from

Reylo types each query from Postgres's own analysis of it.

Reylo sends each query to your live database [prepared](https://www.postgresql.org/docs/current/sql-prepare.html) to read Postgres's parameter and column types. It then reads constraints, keys and nullability from the catalog. If a later migration retypes a column, Reylo warns at run time and flags it on [`reylo:query`](https://reylo.dev/docs/typescript/observability#schema-drift).

## Search path

Unqualified table, type, and function names resolve on the search path of Reylo's type-check connection. Pass `search_path` in the URL's `options` parameter to set it per connection:

`.env`:

```sh
DATABASE_URL=postgres://localhost:5432/app?options=-c%20search_path%3Dtenant,public
```

Or set a default on the database or role:

```sql
alter database app set search_path = tenant, public;
alter role app set search_path = tenant, public;
```

A search path set only on your app's connection (Knex's `searchPath` or `set search_path`) doesn't reach the type check. Use the same path for both, or schema-qualify names so runtime queries hit the tables Reylo typed.

## Data types

Each Postgres type has one TypeScript type and one Rust type.

**TypeScript**

In TypeScript, `.run()` returns the same value for a type on every driver. The exception is what [`Bun.sql` loses](https://reylo.dev/docs/postgres#drivers) before Bun 1.4.4:

| SQL type | TypeScript | The value `.run()` returns |
| --- | --- | --- |
| `smallint`, `integer`, `oid` | `number` | `42` |
| `bigint`, `bigserial`, `count(*)` | `bigint` | `9007199254740993n` |
| `real`, `double precision` | `number` | `1.1` |
| `numeric`, `money` | `string` | `"12.50"`, `"1.50"` |
| `text`, `varchar`, `char`, `uuid` | `string` | `"Ada"` |
| `boolean` | `boolean` | `true` |
| `date` | `string` | `"2026-10-20"` |
| `timestamp` | `string` | `"2026-10-20T10:00:00.123456"` |
| `timestamptz` | `string` | `"2026-10-20T08:00:00.123456Z"` |
| `time`, `timetz` | `string` | `"10:00:00"` |
| `interval` | `string` | `"P1DT2H3M4S"` |
| `json`, `jsonb` | `Json` | `{ a: 1 }` |
| `json`, `jsonb` a JSON Schema `CHECK` holds | what the schema admits | `{ x: 10, y: 20 }` |
| JSON the statement builds (`jsonb_build_object`, `jsonb_agg`, `jsonb_object_agg`) | the object or array it builds | `{ total: 12.5 }` |
| `bytea` | `Uint8Array` | `Uint8Array.of(1, 2, 255)` |
| An array | an array of its element type | `["math", "poetry"]` |
| An enum | the union of its labels | `"admin"` |
| A domain | its base type | its base type's |
| A row value of a table, a subquery or a composite type | an object of its fields | `{ id: 1, name: "Ada" }` |
| An array of those rows | an array of objects | `[{ id: 1, name: "Ada" }]` |
| `point`, `box`, `circle` and the other geometric types | an object of its fields | `{ x: 1.5, y: -2 }` |
| A range | an object of its bounds | `{ lower: 1, upper: 5, bounds: "[)" }` |
| A multirange | an array of ranges | `[{ lower: 1, upper: 3, bounds: "[)" }]` |
| pgvector's `vector`, `halfvec` | `number[]` | `[1, 2.5, -3]` |
| `hstore` | `Record<string, string \| null>` | `{ a: "1", b: null }` |
| Every other type (`inet`, `tsvector`, `xml`, …) | `string` | `"192.168.0.1"` |

**Rust**

In Rust, `#[reylo::sql]` writes these types:

| SQL type | Rust |
| --- | --- |
| `smallint`, `integer`, `oid`, `reg*` | `i16`, `i32`, sqlx's `Oid` |
| `bigint`, `bigserial`, `count(*)` | `i64` |
| `xid`, `cid`, `xid8` | `u32`, `u64` |
| `real`, `double precision` | `f32`, `f64` |
| `numeric`, `money` | `rust_decimal::Decimal` or `bigdecimal::BigDecimal`; sqlx's `PgMoney` |
| `text`, `varchar`, `char`, `citext`, `uuid` | `String`; `uuid::Uuid` |
| `boolean` | `bool` |
| `date` | `jiff::civil::Date`, `chrono::NaiveDate`, or `time::Date` |
| `timestamp` | `jiff::civil::DateTime`, `chrono::NaiveDateTime`, or `time::PrimitiveDateTime` |
| `timestamptz` | `jiff::Timestamp`, `chrono::DateTime<Utc>`, or `time::OffsetDateTime` |
| `time` | `jiff::civil::Time`, `chrono::NaiveTime`, or `time::Time` |
| `timetz` | sqlx's `PgTimeTz<jiff::civil::Time, jiff::tz::Offset>` |
| `interval` | sqlx's `PgInterval` |
| `json`, `jsonb` | `serde_json::Value` |
| `json`, `jsonb` a JSON Schema `CHECK` holds | sqlx's `Json` of what the schema admits |
| JSON the statement builds (`jsonb_build_object`, `jsonb_agg`, `jsonb_object_agg`) | sqlx's `Json` of what it builds (`BTreeMap<String, V>` for `jsonb_object_agg`) |
| `bytea`, PostGIS `geometry`, `geography` | `Vec<u8>` |
| `inet`, `cidr` | `ipnetwork::IpNetwork`, or `ipnet::IpNet` |
| `macaddr`, `macaddr8` | `mac_address::MacAddress`; `String` |
| `bit`, `varbit` | `bit_vec::BitVec` |
| An array | a `Vec` of its element type; in a column, each element an `Option` where it may be `NULL` |
| `int2vector`, `oidvector` | `Vec<i16>`, `Vec<Oid>` |
| An enum, or `text` a `CHECK` lists values for | an enum the module holds |
| A domain | its base type |
| A row value of a table, a subquery or a composite type | a struct the module holds |
| `point`, `box`, `circle` and the other geometric types | sqlx's `PgPoint`, `PgBox`, `PgCircle` and the rest |
| A range | sqlx's `PgRange` |
| A multirange | fails to compile, since sqlx rejects Postgres multiranges (`typtype = 'm'`) when preparing a statement: cast it to `text`, or `array(select unnest(col))` |
| pgvector's `vector`, `halfvec`, `sparsevec` | `pgvector::Vector`, `pgvector::HalfVector`, `String` |
| `hstore`, `ltree`, `lquery`, `cube`, `earth` | sqlx's `PgHstore`, `PgLTree`, `PgLQuery`, `PgCube` |
| `xml`, `jsonpath`, `tsvector`, `tsquery`, `pg_lsn`, `tid`, `refcursor`, `pg_snapshot`, `ltxtquery` | `String` |
| `void`, as `pg_sleep` returns | `()` |

A type from a crate other than sqlx comes from the [features you turn on](https://reylo.dev/docs/rust#install). Values a Rust type can't represent, like `infinity` in a `date` or an empty range, fail when the row is read. A parameter of an extension type (`hstore`, `vector`, `ltree`, `cube`, `geometry`, …) needs that extension's schema on the connection's `search_path`. Custom types without a Postgres binary format, such as `seg` or `isbn`, fail to compile and ask you to cast them to `text`.

In TypeScript, each example below pairs a SQL value with the value `.run()` returns for it: `select <SQL> as v` returns the row `{ v: <JavaScript> }`.

### Integers

A `bigint` comes back as a JavaScript `bigint`. So does `count(*)`, since Postgres types it `bigint`. To get a `number`, cast to `int` in the query:

`main.ts`:

```ts
import countOrders from "./pg_count_orders.sql";

const counts = await db.run(countOrders);
//    ^? const counts: {
//           total: bigint;
//           total_number: number;
//       }
```

`pg_count_orders.sql`:

```sql
select count(*) as total, count(*)::int as total_number
from orders
```

Postgres types a `sum()` by what it adds up. An `integer` column sums to a `bigint`, and a `bigint` column to a `numeric`, which comes back as a `string`:

- `sum(2::integer)` → `2n`
- `sum(2::bigint)` → `"2"`
- `sum(2.5::numeric)` → `"2.5"`

### IDs

In TypeScript, an unambiguous foreign key takes the ID type of its primary key:

`main.ts`:

```ts
import orders from "./pg_orders_by_user.sql";

const rows = await db.run(orders, { user: 42 });
//    ^? const rows: {
//           id: Id<bigint, "public.orders.id">;
//           user_id: Id<number, "public.users.id">;
//       }[]
```

`pg_orders_by_user.sql`:

```sql
select id, user_id from orders where user_id = :user
```

List parameters compared directly against a key carry the key's ID type too. That covers `in (:a, :b)`, `= any(:ids)`, and `= all(:ids)` without an explicit cast:

`main.ts`:

```ts
import ordersByUsers, { type Params } from "./pg_orders_by_users.sql";
//                           ^? type Params = {
//                                  users: Id<number, "public.users.id">[];
//                              }

const rows = await db.run(ordersByUsers, { users: [1, 2] });
```

`pg_orders_by_users.sql`:

```sql
select id, user_id from orders where user_id = any(:users)
```

Reylo distinguishes single-column integer, text, `varchar` and UUID primary keys. Each key is named `schema.table.column`.

You can pass a plain value or an ID of the right type. Explicit casts, expressions, and views keep plain types. So does a parameter inside a subquery. Widening an ID to a plain primitive loses the distinction. To turn off the check for a project, set [`js.brand_ids`](https://reylo.dev/docs/configuration#jsbrand_ids) to `false`.

### Decimals

A `numeric` comes back as its exact text, keeping the column's scale, and so does an `avg()`. A `money` comes back as its exact decimal text too. A `money` parameter takes that text, to the cent:

- `12.50::numeric` → `"12.50"`
- `avg(2::integer)` → `"2.0000000000000000"`
- `1234.5::money` → `"1234.50"`

Postgres reads a `money` parameter in the session's `lc_monetary`. Under `de_DE`, it would store `1234.56` as `123456.00`. So Reylo checks the locale once per client, and refuses any other than the C locale's. Set `lc_monetary = 'C'`, or cast through `numeric` both ways, as `:fee::numeric`.

### Dates and times

No value comes back as a `Date`. A `timestamptz` is the instant in UTC, in ISO 8601 with a `Z`. An `interval` is an ISO 8601 duration. The other types are the text Postgres writes, with a `T` in a `timestamp`:

`main.ts`:

```ts
import orderDates from "./pg_order_dates.sql";

const order = await db.run(orderDates, { id: 1 });
//    ^? const order: {
//           placed_at: string;
//           ships_on: string | null;
//       } | null
```

`pg_order_dates.sql`:

```sql
select placed_at, ships_on from orders where id = :id
```

If your runtime has `Temporal`, read the instant with `Temporal.Instant.from()`, the date with `Temporal.PlainDate.from()` and an interval with `Temporal.Duration.from()`. You can pass each value back in as a parameter unchanged ([What a parameter takes](https://reylo.dev/docs/postgres#what-a-parameter-takes)).

**Fractions of a second**

A `timestamptz` or `timestamp` always has six fraction digits, so two of them sort correctly as strings. A `Date` keeps only milliseconds. A value passed through one loses its microseconds, so `where placed_at > :since` can match the row it came from. Pass back the text `.run()` returned.

- `'2026-10-20 10:00:00.123456+00'::timestamptz` → `"2026-10-20T10:00:00.123456Z"`
- `'2026-10-20 10:00:00.5+00'::timestamptz` → `"2026-10-20T10:00:00.500000Z"`
- `'2026-10-20 10:00:00+00'::timestamptz` → `"2026-10-20T10:00:00.000000Z"`

**Infinity**

Postgres's `infinity` and `-infinity` come back as those words, in every date and time type, so `Temporal` can't parse them.

- `'infinity'::timestamptz` → `"infinity"`
- `'-infinity'::date` → `"-infinity"`

**Years past 9999 or before 1 AD**

A date or time outside 0000–9999 uses ISO 8601's extended year, a sign and six digits, as `Temporal` does. The year 0000 is 1 BC, so 2 BC is `-000001`.

- `'12345-01-01'::date` → `"+012345-01-01"`
- `'0002-06-01 BC'::date` → `"-000001-06-01"`
- `'0002-06-01 12:00:00 BC'::timestamp` → `"-000001-06-01T12:00:00.000000"`
- `'12344-12-31 18:30:00+00'::timestamptz` → `"+012344-12-31T18:30:00.000000Z"`
- `'5874897-12-31'::date` → `"+5874897-12-31"`

**Times**

A `time` or `timetz` is the text Postgres writes in its default `DateStyle`. If your session changes it, the text changes too. A `date`, `timestamp`, or `timestamptz` is read in the ISO style only. Under another `DateStyle`, `.run()` throws rather than return a date in another format. The type check reports it too. Inside JSON, bare dates and timestamps stay ISO, while a date or timestamp range or multirange is its text in the session's `DateStyle`.

- `'10:00:00+02'::timetz` → `"10:00:00+02"`

**Intervals**

An interval is an ISO 8601 duration with its sign in front, which `Temporal.Duration.from()` reads. Postgres signs an interval's months, days and time separately. When those differ, each part keeps its own sign, which `Temporal` can't read. Under another `IntervalStyle`, the text is Postgres's own.

- `'1 day 02:03:04'::interval` → `"P1DT2H3M4S"`
- `'1 year 2 mons'::interval` → `"P1Y2M"`
- `'-1 day'::interval` → `"-P1D"`
- `'1 mon -1 day'::interval` → `"P1M-1D"`

### JSON

A `json` or `jsonb` column is typed `Json`, any JSON value. A `CHECK` narrows it, and so does JSON your query builds. Reylo exports the type:

```ts
type Json = string | number | boolean | null | { [key: string]: Json | undefined } | Json[];
```

A `CHECK` of the value's kind is all it takes for an object or an array: `jsonb_typeof(doc) = 'object'` types `doc` as `{ [key: string]: Json }`, and `= 'array'` as `Json[]`. A JSON Schema `CHECK` says more:

`main.ts`:

```ts
import events from "./pg_events.sql";

const rows = await db.run(events);
//    ^? const rows: {
//           kind: "click" | "key";
//           payload: {
//               x?: number;
//               y?: number;
//               code?: string;
//           };
//       }[]
```

`pg_events.sql`:

```sql
select kind, payload from events
```

JSON your query builds is typed from what you put in it. That covers the `build_object`, `build_array`, `agg`, and `object_agg` functions, `to_jsonb` of a whole row, and built `jsonb` objects edited with `||` or `- 'key'`:

`main.ts`:

```ts
import orderSummaries from "./pg_order_summaries.sql";

const rows = await db.run(orderSummaries);
//    ^? const rows: {
//           name: string;
//           summary: {
//               total: string;
//               placed_at: string;
//               paid: boolean;
//           };
//       }[]
```

`pg_order_summaries.sql`:

```sql
select u.name,
  jsonb_build_object(
    'total', o.total,
    'placed_at', o.placed_at,
    'paid', o.paid
  ) as summary
from orders o
join users u on u.id = o.user_id
```

A key given twice in one object is an error. Under an edit that keeps it, or where null keys are left out, that object is `Json`. With `||`, a shared key takes the right side's value. A JSON value inside built JSON may be `null`, even from a `not null` column, since it can hold JSON's `null`. A JSON Schema `CHECK` that refuses null rules that out.

A schema's type carries through an aggregate, and `to_jsonb` of a row is typed column by column, enums included:

`main.ts`:

```ts
import eventsByKind from "./pg_events_by_kind.sql";

const groups = await db.run(eventsByKind);
//    ^? const groups: {
//           kind: "click" | "key";
//           payloads: {
//               x?: number;
//               y?: number;
//               code?: string;
//           }[];
//       }[]
```

`pg_events_by_kind.sql`:

```sql
select kind, jsonb_agg(payload order by id) as payloads
from events
group by kind
```

A whole row through `to_jsonb`:

`main.ts`:

```ts
import userRow from "./pg_user_row.sql";

const row = await db.run(userRow, { id: 1 });
//    ^? const row: {
//           user: {
//               id: number;
//               name: string;
//               email: string | null;
//               role: "admin" | "member";
//               tags: string[];
//               created_at: string;
//           };
//       } | null
```

`pg_user_row.sql`:

```sql
select to_jsonb(u) as "user" from users u where u.id = :id::int
```

A `case` that builds JSON in each branch is a union of the shapes. Give each one a `kind`, and a `switch` narrows it:

`main.ts`:

```ts
import orderStatus from "./pg_order_status.sql";

const orders = await db.run(orderStatus);
//    ^? const orders: {
//           id: Id<bigint, "public.orders.id">;
//           status: {
//               kind: "paid";
//               ships_on: string | null;
//           } | {
//               kind: "unpaid";
//               since: string;
//           };
//       }[]

for (const { id, status } of orders) {
  switch (status.kind) {
    case "paid":
      console.log(`Order ${id} ships on ${status.ships_on}`);
      break;
    case "unpaid":
      console.log(`Order ${id} is unpaid since ${status.since}`);
  }
}
```

`pg_order_status.sql`:

```sql
select id,
  case
    when paid then jsonb_build_object('kind', 'paid', 'ships_on', ships_on)
    else jsonb_build_object('kind', 'unpaid', 'since', placed_at)
  end as status
from orders
```

Wrap built JSON in `jsonb_strip_nulls`, and each key that may be null is optional, at every depth:

`main.ts`:

```ts
import userProfiles from "./pg_user_profiles.sql";

const users = await db.run(userProfiles);
//    ^? const users: {
//           profile: {
//               name: string;
//               email?: string;
//               last_order?: {
//                   placed_at: string;
//                   ships_on?: string;
//               };
//           };
//       }[]
```

`pg_user_profiles.sql`:

```sql
select jsonb_strip_nulls(jsonb_build_object(
  'name', u.name,
  'email', u.email,
  'last_order', (
    select jsonb_build_object('placed_at', o.placed_at, 'ships_on', o.ships_on)
    from orders o
    where o.user_id = u.id
    order by o.id desc
    limit 1
  )
)) as profile
from users u
```

What changes inside JSON:

**Values inside a document**

Inside JSON, a `numeric` keeps its exact digits as a string, or uses your [`decimal` codec](https://reylo.dev/docs/configuration#jscodecs). Other values can differ from a plain column:

| Value | Inside JSON |
| --- | --- |
| A 64-bit integer past 2^53 | an error naming its column, since `JSON.parse` rounds it |
| An integer past 2^53 in a column a JSON Schema `CHECK` holds | the same error; read its digits with `payload ->> 'big'` |
| A number past 2^53 where such an integer may stand too, as in two members of a `oneOf` | the same error, since it may be that integer rounded |
| A 64-bit integer beside a float | an error naming its column for magnitudes from 2^53 through 2^63, either sign, since it may be that integer rounded; cast to text to read it exactly |
| A number that shares a key with a `numeric`, as `'value', 5` in one branch of a `case` and `'value', price` in another | its digits too: `5` is `"5"` |
| A `numeric` that shares a key with untyped JSON, or under a `decimal` codec with another object's plain text | a number, or an error naming its column where that wouldn't keep its digits; cast it to text to read it exactly |
| A number with more digits than JavaScript keeps, in untyped JSON such as `to_jsonb(price)`, or where a JSON Schema says `"number"` | rounded by `JSON.parse`; cast it to text to read every digit |
| `timestamptz` | the session's time zone, not UTC |
| `bytea` | its text in `bytea_output`, hex by default (octal escapes under `escape`) |
| `oid` | text |
| `interval` | Postgres's own text |
| A year outside 1–9999 | Postgres's own year |
| PostGIS `geometry` | GeoJSON, without M coordinates, rounded to 15 decimal places |
| A type with no JSON cast, such as `vector` | its text |
| A non-finite float | the text `"NaN"`, `"Infinity"`, or `"-Infinity"` |

- `jsonb_build_object('n', 9007199254740993::bigint)` → `throws TypeError`
- `jsonb_build_object('n', 9007199254740993::bigint::text)` → `{ n: "9007199254740993" }`
- `jsonb_build_object('n', 9007199254740993::numeric)` → `{ n: "9007199254740993" }`
- `jsonb_build_object('n', 12.50::numeric)` → `{ n: "12.50" }`
- `json_array(jsonb_build_object('n', 12.50::numeric), null::numeric, 2.5::numeric absent on null)` → `[{ n: "12.50" }, "2.5"]`
- `json_array(jsonb_build_object('n', 12.50::float8), null::float8, 2.5::float8 absent on null)` → `[{ n: 12.5 }, 2.5]`
- `json_array(jsonb_build_object('n', 9007199254740993::bigint), null::bigint, 1::bigint absent on null)` → `throws TypeError`
- `jsonb_build_object('at', '2026-10-20 08:00:00+00'::timestamptz)` → `{ at: "2026-10-20T01:00:00-07:00" }`
- `jsonb_build_object('b', '\x0102ff'::bytea)` → `{ b: "\\x0102ff" }`
- `jsonb_build_object('d', '1 day 02:03:04'::interval)` → `{ d: "1 day 02:03:04" }`
- `jsonb_build_object('d', '0002-06-01 BC'::date)` → `{ d: "0002-06-01 BC" }`
- `json_build_object('u', row(1, 'Ada'))` → `{ u: { f1: 1, f2: "Ada" } }`
- `json_build_object('o', 7::oid)` → `{ o: "7" }`
- `json_build_object('g', 'POINT(1 2)'::geometry)` → `{ g: { type: "Point", coordinates: [1, 2] } }`
- `json_build_object('v', '[1,2.5]'::vector)` → `{ v: "[1,2.5]" }`

**PostGIS geometry inside JSON**

PostGIS converts `geometry` to GeoJSON with a few changes:

| Geometry feature | Inside JSON |
| --- | --- |
| M coordinates | dropped (`POINT ZM(1 2 3 4)` becomes `[1, 2, 3]`) |
| Coordinate precision | rounded to 15 decimal places; use `ST_AsGeoJSON(g, 17)::json` to keep exact digits |
| Non-zero SRID | written as a `crs` member |
| `TIN` and `TRIANGLE` | written as `GeometryCollection` and `Polygon` |
| `CircularString`, `CompoundCurve`, `CurvePolygon`, `MultiCurve`, `MultiSurface`, `PolyhedralSurface` | refused at type check, since PostGIS has no GeoJSON for them; use `ST_CurveToLine(c)` for a curve, or `ST_AsText(c)` |
| `NaN` coordinate | written bare, which isn't valid JSON, so `.run()` throws |

A 4D point drops its M coordinate, and `ST_AsGeoJSON` with 17 digits keeps full precision:

- `json_build_object('g', 'POINT ZM(1 2 3 4)'::geometry)` → `{ g: { type: "Point", coordinates: [1, 2, 3] } }`
- `json_build_object('g', ST_AsGeoJSON(ST_MakePoint(1.0000000000000002, 0), 17)::json)` → `{ g: { type: "Point", coordinates: [1.0000000000000002, 0] } }`

**Aggregates beside columns**

Inside built JSON, an aggregate can sit beside the statement's columns wherever its `GROUP BY` allows. A `group by 1` or by a select-list name gives such an object `Json` values.

```sql
select jsonb_build_object('name', u.name, 'orders', count(o.id)) as summary
from users u
left join orders o on o.user_id = u.id
group by u.id
```

**Aggregates over no rows**

Over no rows, JSON aggregates return SQL null on all Postgres versions. On Postgres 16 to 18, `json_array(select …)` returns SQL null too, while Postgres 19+ returns an empty array. Wrap them in `coalesce(…, '[]')` or `coalesce(…, '{}')` for a non-null result (matching casts work too). A default that builds JSON infers a union. Any other default infers the column as `Json`.

- `jsonb_agg(1) filter (where false)` → `null`
- `coalesce(jsonb_agg(1) filter (where false), '[]')` → `[]`
- `coalesce(jsonb_object_agg('a', 1) filter (where false), '{}')` → `{}`
- `coalesce(json_array(select 1 where false), '[]')` → `[]`

**Null-skipping JSON arrays**

Reylo infers typed items for `json_arrayagg(x)` and `json_array(select x …)`, plus `json_agg_strict(x)` and `jsonb_agg_strict(x)`, on Postgres 16+. An ungrouped query of the three aggregates returns one row even on empty input. The subquery form doesn't group rows. All four skip SQL nulls by default, while JSON null stays an item. Skipping every input returns an empty array, and passing NULL ON NULL to the first keeps SQL nulls:

- `json_arrayagg(null::int)` → `[]`
- `json_arrayagg(null::int null on null)` → `[null]`

**Leaving null keys out**

Under `absent on null`, `json_object` leaves out its own null keys. A nested object keeps its nulls:

```sql
select json_object('name': name, 'email': email absent on null) as contact
from users
```

A null in an array stays, whichever you use:

- `jsonb_strip_nulls(jsonb_build_object('a', null, 'b', jsonb_build_object('c', null)))` → `{ b: {} }`
- `jsonb_strip_nulls(jsonb_build_object('a', jsonb_build_array(1, null)))` → `{ a: [1, null] }`
- `json_object('a': null, 'b': jsonb_build_object('c', null) absent on null)` → `{ b: { c: null } }`

These calls stay `Json`:

- `jsonb_strip_nulls(x, true)` on Postgres 18+, which strips arrays too
- `jsonb_strip_nulls(doc)` over a stored column, or a column of a `with` query or a subquery in `from`

**Object aggregates**

Postgres 16+ `JSON_OBJECTAGG(tag : cost)` and `json[b]_object_agg_{strict,unique,unique_strict}` infer the same typed map as `json[b]_object_agg(tag, cost)`. Under `ABSENT ON NULL` or a strict variant, SQL nulls drop from the value type. Otherwise the key stays with a null value.

- `json_objectagg('a' : null::int absent on null)` → `{}`
- `json_objectagg('a' : null::int null on null)` → `{ a: null }`

**Where a schema's type applies**

A JSON Schema `CHECK`'s type reaches the column wherever you use it as it is. That includes views, subqueries, built JSON, whole rows and parameters written to it.

```sql
insert into events (kind, payload)
values (:kind, :payload)
returning id
```

**Values read from the column**

A value read by literal keys and array indexes is typed by the schema there. It's non-null where `required` and `minItems` guarantee it:

```sql
create extension if not exists pg_jsonschema;

create table orders (
  id bigserial primary key,
  details jsonb not null check (jsonb_matches_schema('{
    "type": "object",
    "properties": {
      "items": {
        "type": "array",
        "minItems": 1,
        "items": {
          "type": "object",
          "properties": {
            "sku": { "type": "string" },
            "qty": { "type": "integer" },
            "size": { "enum": ["S", "M", "L"] }
          },
          "required": ["sku", "qty", "size"],
          "additionalProperties": false
        }
      }
    },
    "required": ["items"]
  }', details))
);
```

```sql
select
  details['items'][0] as first_item,
  details #>> '{items,-1,size}' as last_size,
  details -> 'items' -> 1 ->> 'size' as second_size
from orders
```

The `extract_path` functions, such as `jsonb_extract_path_text(details, 'items', '0', 'sku')`, are typed the same way.

A `json` column keeps both copies of a repeated key, and a path can read the one the check didn't validate. So a path to an optional key is `Json` there. Chain `->`, or use `jsonb`, to keep its type:

```sql
create extension if not exists pg_jsonschema;

create table imports (
  id bigserial primary key,
  raw json not null check (json_matches_schema('{
    "type": "object",
    "properties": {
      "shop": {
        "type": "object",
        "properties": { "region": { "enum": ["eu", "us"] } }
      }
    }
  }', raw))
);
```

```sql
select raw #> '{shop,region}' as by_path,
  raw -> 'shop' -> 'region' as by_arrows
from imports
```

**Where it doesn't**

Most other uses are typed `Json`, such as a key given as a parameter, another expression on the column, or a column under a `union`.

```sql
select payload || '{"seen": true}' as merged, to_jsonb(kind) as k
from events
```

**Changing a JSON Schema check**

Postgres enforces a `CHECK` constraint on every `UPDATE` to a row, even on unrelated columns and while `NOT VALID`. To change a schema on live traffic, widen it with `anyOf` first and deploy readers accepting both shapes. Switch all writers to the new shape, backfill old rows and tighten the check later. Reylo ignores a `NOT VALID` `CHECK` when inferring types until it validates.

**A JSON Schema in a domain**

Postgres reads a table's `CHECK` again for every statement, but a domain's once per connection. Put a large schema in a domain for faster inserts:

```sql
create domain webhook_payload as jsonb
  check (jsonb_matches_schema('{ … }', value));

create table webhooks (
  id bigserial primary key,
  payload webhook_payload not null
);
```

The inferred types stay the same. Switching an existing column to a domain rewrites its table.

**Values your query writes**

Text, numbers, booleans, and `null` you write into JSON are typed as themselves. A `numeric` like `1.50` is still a `string`.

```sql
select jsonb_build_object(
  'kind', 'daily',
  'version', 2,
  'final', true,
  'orders', count(*)
) as report
from orders
```

**Through a `with` query or a subquery**

JSON built in a `with` query or subquery keeps its type when selected, nested, or defaulted with `coalesce(…, '[]')`. Through a `union`, or a `*` over a join that merges columns with `using`, it becomes `Json`.

```sql
with totals as (
  select user_id, jsonb_agg(total) as totals
  from orders
  group by user_id
)
select u.name, t.totals
from users u
join totals t on t.user_id = u.id
```

**Through a `case` or `coalesce`**

A `case` or `coalesce` whose values all build JSON infers a union of their shapes. A `null` branch or a missing `else` makes it nullable. Mixing in a stored or literal JSON value leaves it `Json`.

```sql
select u.name,
  coalesce(
    (
      select jsonb_build_object('last_order', o.placed_at)
      from orders o
      where o.user_id = u.id
      order by o.id desc
      limit 1
    ),
    jsonb_build_object('joined', u.created_at)
  ) as activity
from users u
```

Reylo reads these JSON Schema validators, each by the keywords and draft it enforces:

- pg_jsonschema's `jsonb_matches_schema` and `json_matches_schema`
- `jsonschema`
- `postgres-json-schema`
- `is_jsonb_valid`
- `json_schema_validate`

### Arrays

An array comes back as a JavaScript array of its element type, including arrays of enums and domains:

`main.ts`:

```ts
import orderIds from "./pg_order_ids.sql";

const rows = await db.run(orderIds);
//    ^? const rows: {
//           name: string;
//           tags: string[];
//           order_ids: (bigint | null)[];
//       }[]
```

`pg_order_ids.sql`:

```sql
select u.name, u.tags, array_agg(o.id) as order_ids
from users u
left join orders o on o.user_id = u.id
group by u.id
```

How arrays come back:

**`NULL` elements**

Postgres lets any array contain `NULL`, even in a `NOT NULL` column. So a `text[]` column is typed `(string | null)[]`. An array built from non-null values, like `array[id]` or `array_remove(tags, null)`, is `number[]`. A `CHECK` that keeps `NULL` out, like `array_position(tags, null) is null`, types the elements non-null.

- `'{a,NULL}'::text[]` → `[ "a", null ]`

**Several dimensions**

An array column is typed with one dimension. Postgres doesn't track an array's dimensions, so an `int[]` column can hold `'{{1,2},{3,4}}'` too. Then `.run()` throws, naming the column, and it does the same for an array in a row value's field. To read it, select `to_jsonb(cells)`, or `to_jsonb((u).tags)` for a field, or set [`allow_nested_arrays: true`](https://reylo.dev/docs/configuration#allow_nested_arrays). An array your query builds of arrays, like `array_agg(tags)`, is typed with each level it adds. An array of JSON, `json[]` or `jsonb[]`, keeps one dimension even with the setting, since a JSON value may be an array itself: `'{{1,2},{3,4}}'::jsonb[]` throws, and `'{"[1,2]","[3,4]"}'::jsonb[]` is `[[1, 2], [3, 4]]`.

- `array[array[1, 2], array[3, 4]]` → `[ [ 1, 2 ], [ 3, 4 ] ]`

**pgvector's vectors**

A `vector` or `halfvec` comes back as a `number[]`, and a parameter of either takes one. Values that are `NaN`, infinite or empty are rejected before the query runs. A `sparsevec` comes back as its text.

- `'[1,2.5,-3]'::vector` → `[ 1, 2.5, -3 ]`
- `'[0.1,2]'::halfvec` → `[ 0.099975586, 2 ]`
- `'{1:1.5,3:2}/4'::sparsevec` → `"{1:1.5,3:2}/4"`

### Enums and domains

An enum is typed as the union of its labels. So is a `text` column whose `CHECK` limits it to a list, as `kind in ('click', 'key')`. A `text[]` column held within a list by `tags <@ array['a', 'b']` is an array of that union. A domain is typed as its base type.

An integer column limited by `check (rating in (1, 2, 3))` is a union of those numbers in a result. A parameter written to it is still a `number`.

A `where` like `kind = 'click'` narrows an enum or a checked column to the values it keeps. A value inside JSON your query builds keeps them all, unless a `case` branch leaves only one.

A parameter compared with a checked column takes its values too, as in `kind = :kind`, `kind in (:a, :b)`, or `kind = any(:kinds)`. If you also use the parameter for something else in the query, compare it by order (`kind > :kind`), or cast it as `:kind::text`, it takes any string.

- `'{admin,member}'::user_role[]` → `[ "admin", "member" ]`

A domain over `jsonb` with a JSON Schema `CHECK` is typed by its schema. A `CHECK` added `NOT VALID` is ignored, since older rows may break it.

### Row values and geometric types

A row value of a table or a composite type comes back as an object of its fields. So does each geometric type: a `point` is `{ x, y }`, a `circle` is `{ center, radius }`. A parameter of either takes the same object.

`main.ts`:

```ts
import buyers from "./pg_buyers.sql";

const rows = await db.run(buyers);
//    ^? const rows: {
//           id: Id<bigint, "public.orders.id">;
//           buyer: {
//               id: number;
//               name: string;
//               email: string | null;
//               role: "admin" | "member";
//               tags: string[];
//               created_at: string;
//           };
//           pin: {
//               x: number;
//               y: number;
//           } | null;
//       }[]
```

`pg_buyers.sql`:

```sql
select o.id, u as buyer, point(1.5, -2) as pin
from orders o
join users u on u.id = o.user_id
```

A row with two fields of one name is an error, since JavaScript keeps only one of them. Give one of them another name.

An array of whole rows comes back as an array of objects, with each field read as a column is. It reads the fields of a subquery, which Postgres itself types only as `record`, and it nests to any depth:

`main.ts`:

```ts
import authors from "./pg_authors.sql";

const rows = await db.run(authors);
//    ^? const rows: {
//           id: Id<number, "public.users.id">;
//           orders: {
//               id: bigint;
//               total: string;
//               placed_at: string;
//           }[];
//       }[]
```

`pg_authors.sql`:

```sql
select u.id,
  array(
    select o from (
      select id, total, placed_at from orders where user_id = u.id order by id
    ) o
  ) as orders
from users u
```

How a nested array comes back:

- **Arrays of rows.** An `array(…)` is `[]` over no rows, where an `array_agg` of the same rows is `null`. An element is `null` only where an outer join nulls its whole row. Each level of nesting escapes the quotes inside it again, so build deeply nested rows as JSON instead.
- **The row's alias.** Give the subquery an alias that no table in the query has as a column, as `o` above. If a column shares that name, Postgres reads the column instead and Reylo types it as `string`.

**Geometric types**

A `lseg` and a `polygon` are arrays of their points, and a `path` says whether it is closed.

- `box(point(3, 4), point(1, 2))` → `{ high: { x: 3, y: 4 }, low: { x: 1, y: 2 } }`
- `'[(0,0),(1,1)]'::path` → `{ closed: false, points: [ { x: 0, y: 0 }, { x: 1, y: 1 } ] }`
- `'((0,0),(1,1),(2,0))'::polygon` → `[ { x: 0, y: 0 }, { x: 1, y: 1 }, { x: 2, y: 0 } ]`
- `circle(point(1, 2), 3)` → `{ center: { x: 1, y: 2 }, radius: 3 }`

**Rows without field names**

A row whose fields Postgres doesn't name, as `row(…)` builds, comes back as its text. To get an object, cast it to a composite type, or select it from a subquery that names its columns.

- `row(1, 'Ada')` → `"(1,Ada)"`

### Ranges

A range comes back as an object of `lower`, `upper` and `bounds`, the brackets around them. An unbounded end is left out. An empty range is `{ empty: true }`, and a multirange is an array of ranges. A parameter takes the same object, with `bounds` defaulting to `"[)"`.

`main.ts`:

```ts
import deliveries from "./pg_deliveries.sql";

const rows = await db.run(deliveries);
//    ^? const rows: {
//           id: Id<bigint, "public.orders.id">;
//           delivery: {
//               empty: true;
//           } | {
//               lower?: string;
//               upper?: string;
//               bounds: "[)" | "[]" | "(]" | "()";
//           };
//       }[]
```

`pg_deliveries.sql`:

```sql
select id, tstzrange(placed_at, placed_at + interval '1 day') as delivery
from orders
```

How a range comes back:

**Bounds**

Postgres writes a range of integers or dates as `[)`, whatever the query wrote, and an unbounded end as exclusive. An infinite bound is a bound, unlike an unbounded end.

- `int4range(1, 5, '[]')` → `{ lower: 1, upper: 6, bounds: "[)" }`
- `numrange(1.5, null, '(]')` → `{ lower: "1.5", bounds: "()" }`
- `daterange('2026-10-20', 'infinity')` → `{ lower: "2026-10-20", upper: "infinity", bounds: "[)" }`
- `'empty'::int4range` → `{ empty: true }`
- `int4multirange(int4range(1, 3), int4range(5, 7))` → `[ { lower: 1, upper: 3, bounds: "[)" }, { lower: 5, upper: 7, bounds: "[)" } ]`

## Nullability

Each column can be null unless Reylo can tell it [never is](https://reylo.dev/docs?example=left-joins#inference). On Postgres:

- **Inherited tables.** A `NOT NULL` constraint holds in every table that inherits from its table.
- **Whole rows.** Postgres types a subquery's whole row only as `record`. Reylo types it field by field.
- **SQL functions.** A function in `language sql` is typed as the one statement in its body, whether that reads or writes. If it only reads, mark it `stable`: Postgres then plans its body into your query. Leave one that writes `volatile`, the default, since Postgres refuses to run it as `stable`.
- **Aggregates over non-empty groups.** Aggregates such as `sum`, `avg`, `min`, `max`, `array_agg` and `json_agg` stay non-null when their argument is non-null (with no `filter (where …)`) and every group holds a row. That holds under a plain `group by` (not `rollup`, `cube`, or `()`), a `having` such as `having count(*) > 0`, or no `where` over no `from`, `values`, or a non-empty subquery or `with` query. For example, `select max(id) as top from users having count(*) > 0` infers a non-null `top` (returning a row or `null`), and `select sum(1), json_agg(1)` is non-null in both columns.
- **Adding two paths** can return null. Postgres returns `null` for `path + path` when either path is closed.
- **Casting a timestamp to `time` or `timetz`** can return null. An infinite timestamp has no time of day.
- **Computed fields on a left join.** Testing `p.f` in `where` when `p` has no column `f` calls the function `f(p)`. A function can still return a value for a missing row, so the joined table's columns stay nullable.
- **Check constraints.** A column is non-null wherever a check would fail if it were null. With `check (kind <> 'service' or name is not null)`, `name` is non-null under `where kind = 'service'`. The same goes for `check ((kind = 'service') = (name is not null))`, and for `check (kind = 'circle' and radius is not null or kind = 'square' and side is not null)`. Write the kind as a literal, since Reylo doesn't know a parameter's value. A check still marked `not valid` doesn't count.
- **Case branches.** A branch reads its columns as `where` would on its `when`, once every earlier `when` failed. After `when note is null`, `note` is non-null in the `else`. A `case` with no `else` is non-null when its `when`s name every value of a `not null` enum or checked column.
- **Your own operators, casts and functions** tell Reylo nothing, and neither do an extension's. Their results may be null. To say a value is never null, write `coalesce(x, …)` or `where x is not null`.

## Cardinality

Reylo infers [how many rows](https://reylo.dev/docs?example=unique-keys#inference) a query returns. On Postgres:

- **Unique indexes on an expression** count when the query compares the same expression, cast included.
- **Partial unique indexes** count only when the `where` includes the index's condition. An index `where status in ('open', 'paid')` counts under `status = 'open'` too.
- **A key compared with a converted value** finds one row, as in `where hash = decode(:hash, 'hex')` or `where ip = :ip::inet`.
- **A key type your database converts** with a cast of its own, such as `create cast (text as int) with inout as implicit`, counts beside a parameter or a value cast to that type. Beside another expression, the query can return an array. In `where code = abs(:n::int)`, the keys `'01'` and `'1'` both equal `1`.
- **A fallback for a missing row** can match a second key. After `left join members m on m.team = t.id and m.id = 10`, the condition `t.id = coalesce(m.team, 1)` can find two teams, so the query returns an array. With a plain `t.id = m.team` it returns a row or `null`.
- **A single group** returns one row even on empty input with `group by ()`. With no `group by` or with `group by ()`, `having` filters that group. For example, `select count(*) as n from orders having count(*) > 1` returns a row or `null`. A set-returning expression can still produce several rows.
- **SQL/JSON constructors.** Ungrouped aggregates inside `json_object` or value-list `json_array` group rows, while window calls do not. Inner set calls in `json_array(select …)` don't multiply outer rows, unlike direct outer calls. Unequal sets across that inner `select` list and `order by` can make nested fields nullable.
- **Writes that join** still return a row or `null` when their key is matched. That includes `from`, `using` and a one-row `with` query.
- **`BEFORE` row triggers** can return `NULL` to skip a row, making the write return a row or `null`. A PL/pgSQL trigger that always returns `new` skips nothing.
- **Nondeterministic collations** bound nothing. Under one, `'a'` can equal `'A'`, so a unique key can match several rows. One unique index still counts: one on just a string column cast to a domain with that collation, such as `((email::ci_text))`. A query that compares the same cast with a literal, under that collation, matches at most one row. A partial index of that shape doesn't count.
- **A `varchar` key** compared with a `char` value bounds nothing, since trailing blanks don't count.
- **SQL functions** bound a key only where their body calls nothing volatile, whatever their label. A `stable` function that calls `random()` runs again for each row. A function in another language, such as PL/pgSQL, is taken at its label.
- **A comparison with a bare `null`** by `=` bounds no key. With `transform_null_equals` on, Postgres reads `x = null` as `x is null`.

## Parameters

Postgres infers parameter types when preparing a statement, and Reylo checks each value against those types before binding it.

### Placeholders

Write parameters as `:name`, and pass `.run()` an object with those names. You can use Postgres's `$1` instead, but not both in one query. Then `.run()` takes an object keyed by number, `{ 1: 42 }`.

A colon right after a subscript's `[` starts a slice, so `tags[:n]` holds the first `n` elements. To subscript with a parameter, wrap it in parentheses: `tags[(:i)]`.

A colon that separates a JSON key from its value, or a slice's bounds, is no parameter, however it's spaced: `json_object(title :body)` and `tags[f(x):n]` take none.

### What a parameter takes

A parameter accepts the same values `.run()` returns for its type. You can pass a row straight into the next query:

| SQL type | A parameter takes |
| --- | --- |
| `smallint`, `integer` | `number` |
| `bigint`, `limit`, `offset` | `number`, `bigint` or a string of digits |
| `numeric` | `string` |
| `boolean` | `boolean` |
| `date`, `timestamp`, `time` | `string` |
| `timestamptz` | a `string` that names its zone |
| `interval` | a `string`: an ISO 8601 duration (`-P1D` too) or Postgres's own text |
| `json`, `jsonb` | any value `JSON.stringify` writes, such as a `Date` inside an object, but no `NaN` or infinity, or what the column's JSON Schema admits |
| `bytea` | `Uint8Array` |
| An array | an array of its element's parameter type, without `null` |
| An enum | the union of its labels |
| `text`, `varchar` a `CHECK` limits to a list | the union of the list, written into the column or compared with it by `=`, `<>`, or `in`, with no cast |
| pgvector's `vector`, `halfvec` | `number[]` |
| `hstore` | an object whose values are strings or `null` |
| A row value, a geometric type, a range | the object `.run()` returns for it |

How dates and times go in:

**Dates and times**

A date or time parameter takes text, never a `Date`, since drivers convert a `Date` in different time zones. A `timestamptz` needs a zone in its text, as `.run()` returns it, so pass a `Date` as `date.toISOString()`:

`main.ts`:

```ts
import ordersSince from "./pg_orders_since.sql";

await db.run(ordersSince, { since: "2026-10-12T19:06:48Z" });
await db.run(ordersSince, { since: new Date().toISOString() });
// rejected before the query runs: the text names no zone
await db.run(ordersSince, { since: "2026-10-12 19:06:48" });
```

`pg_orders_since.sql`:

```sql
select id from orders where placed_at > :since
```

**JSON text**

A JSON parameter is sent as JSON, so a string is stored as a JSON string. To pass JSON text you already have, cast it from text:

`main.ts`:

```ts
import addEvent from "./pg_add_event_text.sql";

// stored as the object {"x": 1}
await db.run(addEvent, { payload: '{"x": 1}' });
```

`pg_add_event_text.sql`:

```sql
insert into events (kind, payload)
values ('click', :payload::text::jsonb)
```

**JSON null**

Where the query takes no null for a JSON parameter, `null` is JSON's `null`. Where it takes null, as with [`nullable(jsonb)`](https://reylo.dev/docs/postgres#parameters-that-may-be-null), `null` is SQL's `NULL`. So to keep `doc` for `null`, write `coalesce(:doc::nullable(jsonb), doc)`.

`main.ts`:

```ts
import jsonKind from "./pg_json_kind.sql";

// "null": the parameter is JSON's null
const { kind } = await db.run(jsonKind, { doc: null });
```

`pg_json_kind.sql`:

```sql
select jsonb_typeof(:doc::jsonb) as kind
```

A `bytea` parameter takes only a `Uint8Array`. It rejects base64 or hex text, which each driver would store differently. Decode the text into a `Uint8Array` first.

### Parameters that may be null

A parameter accepts `null` in two places. Such a parameter is optional in `.run()`, and leaving it out passes `null`.

**Cast to `nullable(…)`**

A cast to `nullable(type)` makes the parameter that type or `null`.

```sql
select id, name
from users
where role = coalesce(:role::nullable(user_role), role)
```

**Written to a nullable column**

Written directly into a column that accepts `NULL`, with no cast. A column accepts it unless it's `NOT NULL`, its domain is `not null`, or a `check (… is not null)` covers it. It also refuses `NULL` when passing `NULL` makes a `NOT NULL` generated column `NULL`, like `nu + 1`.

```sql
insert into orders (user_id, total, ships_on)
values (:user_id, :total, :ships_on)
```

Any other cast sets the parameter's whole type, so `:email::text` never accepts `null`. Neither `coalesce` nor a null test makes a parameter nullable. A `nullable(…)` parameter written to a column that refuses `null` is an error.

## Database errors

With [`.try()`](https://reylo.dev/docs/typescript/api#try), a Postgres error comes back as `{ error }`. Its fields have the same names on every driver:

| Field | What it holds |
| --- | --- |
| `code` | The SQLSTATE, as `"23505"`: one of the 251 that Postgres defines, or one a function raises itself (`raise ... using errcode = 'U0001'`) |
| `severity` | `ERROR`, or `FATAL` when the session ended |
| `message`, `detail`, `hint` | The server's texts |
| `position` | Where in the statement the error is, as a character's place from 1 |
| `where` | The functions the error was raised in |
| `schema`, `table`, `column`, `dataType`, `constraint` | What the error is about: a unique violation's constraint and table, a not-null violation's column, a domain's type |

Since a function may raise any code, TypeScript takes any string for `code`. A code's condition name is `postgresErrors[code]`, imported from `reylo`.

- When the query sets off no code a user or an extension wrote, its error type is narrowed. Its `code` is one Postgres defines. A constraint violation names only the constraints, tables and columns the query writes. A trigger, rule, policy or user function anywhere in its path turns this off.
- A failed query ends a Postgres transaction. Inside [`.transaction()`](https://reylo.dev/docs/typescript/api#transactions), `tx.try()` runs its query on a savepoint, so the transaction carries on after the error:

  ```ts
  await db.transaction(async (tx) => {
    const added = await tx.try(addMember, { teamId, userId });
    await tx.run(recordActivity, { teamId, userId });
    return added.error?.constraint === "team_members_pkey";
  });
  ```

  When a query fails through `tx.run()`, the transaction rolls back and `.transaction()` throws, even if your function catches the error. To try several queries as one, open a nested transaction with `tx.transaction()`.

## Drivers

Reylo decodes its query results itself, so your client's type parsers don't affect Reylo's queries, or the reverse. Type checking reads your schema over its own connection, whatever driver your app uses.

Every driver checks an [`AbortSignal`](https://reylo.dev/docs/typescript/api#cancellation) before sending. Drivers that also cancel a running query say so below.

Each example below runs this query:

```sql
select id, name, email from users where id = :id
```

### `pg`

Pass a `Pool`, a connected `Client`, or a client taken from the pool:

`main.ts`:

```ts
import pg from "pg";
import { reylo } from "reylo/adapters/pg";
import getUser from "./pg_get_user.sql";

const db = reylo(new pg.Pool({ connectionString: process.env.DATABASE_URL! }));
const user = await db.run(getUser, { id: 1 });
```

How `pg` runs queries:

- **Options and wrappers.** A client created with `binary: true` isn't supported, and neither is `pg.native`. A retry wrapper around a `Pool` must stay a `Pool`, as a subclass or a proxy. On any other object, `reylo()` throws.
- **Unnamed queries.** Queries on `pg` run unnamed, so Postgres plans each call. Wrappers that add a `name` aren't supported. Use [postgres.js](https://reylo.dev/docs/postgres#postgresjs) or [`Bun.sql`](https://reylo.dev/docs/postgres#bunsql) if you want statements prepared once per connection.
- **Streams.** [`.stream()`](https://reylo.dev/docs/typescript/api#stream) takes a `Pool`, since each stream holds a connection of its own.
- **Cancellation.** On a `Pool`, [`{ signal }`](https://reylo.dev/docs/typescript/api#cancellation) cancels a running query, writes included, and stops waiting for a free connection. A statement that finishes before the cancel lands resolves. Reylo checks out a connection for the query and closes it after a cancel, so a late cancel can't stop another caller's query. A `Client` or a client taken from the pool checks the signal before sending only. So does a `Pool` with `pipeline: true` or a custom `query()` or `connect()`, without ending the wait for a connection.

### postgres.js

Pass the client `postgres()` returns, or a transaction, savepoint or reserved connection taken from it:

`main.ts`:

```ts
import postgres from "postgres";
import { reylo } from "reylo/adapters/postgres";
import getUser from "./pg_get_user.sql";

const sql = postgres(process.env.DATABASE_URL!, {
  // plan each run with its values, so optional filters keep their indexes
  connection: { plan_cache_mode: "force_custom_plan" },
});
const db = reylo(sql);
const user = await db.run(getUser, { id: 1 });
```

How postgres.js runs queries:

- **Prepared statements.** Reylo prepares queries on each connection, as postgres.js prepares its own. Behind a transaction pooler like PgBouncer, pass `prepare: false` and Reylo runs unprepared too.
- **Custom plans.** Setting `plan_cache_mode` plans each run with its values. Without it, Postgres can switch to a generic plan after five runs, slowing [optional filters](https://reylo.dev/docs/typescript/dynamic-queries).
- **Row transforms.** Using `transform.row` needs postgres.js 4.2.
- **Streams.** [`.stream()`](https://reylo.dev/docs/typescript/api#stream) needs postgres.js 3.4 or later, and the client `postgres()` returns. Each stream reserves a connection of its own.
- **Cancellation.** On postgres.js 4.2 and later, `{ signal }` cancels queued and running queries on Postgres, writes included. A statement that finishes before the cancel lands resolves; older versions check the signal before sending only. On a pool, Reylo reserves a connection for the query so no other caller's query queues behind it. Waiting for that connection is bounded by the signal and `queue_timeout`, not `query_timeout` (which starts only when the query is sent). Use postgres.js 4.3.0 or later; on 4.2, a late cancel can still stop the connection's next query with `57014`. Inside a transaction or reserved connection, a late cancel can still stop another concurrent query on that connection.

### `pg-promise`

Pass the `db` that `pgp()` returns, or the context a task or transaction hands its callback:

`main.ts`:

```ts
import pgPromise from "pg-promise";
import { reylo } from "reylo/adapters/pg-promise";
import getUser from "./pg_get_user.sql";

const pgp = pgPromise();
const db = reylo(pgp(process.env.DATABASE_URL!));
const user = await db.run(getUser, { id: 1 });
```

A `receive` event that rewrites results isn't supported. Neither is a database initialized with `pgNative: true`.

### `slonik`

Pass the pool, or the connection or transaction a callback is handed:

`main.ts`:

```ts
import { createPool } from "slonik";
import { reylo } from "reylo/adapters/slonik";
import getUser from "./pg_get_user.sql";

const db = reylo(await createPool(process.env.DATABASE_URL!));
const user = await db.run(getUser, { id: 1 });
```

Reylo's queries get their own values, whatever type parsers the pool has. This needs Slonik 49.12.0 or later. Reylo loads the app's own `slonik` at run time, so a bundled server keeps `slonik` external. An interceptor that rewrites rows, with `transformRow`, isn't supported.

Slonik's `transactionRetryLimit` retries a transaction callback up to five times on serialization failures by default. Calling `db.transaction()` ignores that setting, runs the callback once, and rejects with the error like every other driver.

### `Bun.sql`

Pass the client, or a transaction, savepoint or reserved connection taken from it:

`main.ts`:

```ts
import { SQL } from "bun";
import { reylo } from "reylo/adapters/bun-sql";
import getUser from "./pg_get_user.sql";

const sql = new SQL(process.env.DATABASE_URL!, {
  // plan each run with its values, so optional filters keep their indexes
  connection: { plan_cache_mode: "force_custom_plan" },
});
const db = reylo(sql);
const user = await db.run(getUser, { id: 1 });
```

Bun.sql prepares each statement once per connection. Setting `plan_cache_mode` keeps a query with [optional filters](https://reylo.dev/docs/typescript/dynamic-queries) using its indexes.

From Bun 1.4.4, Reylo decodes the bytes Bun receives itself, so each type comes back as on the other drivers. Before 1.4.4, Bun loses a timestamp's microseconds and dates before 1 AD. It also fails on some arrays, such as a `NULL` in an `int4[]`, and parses JSON itself, so a `numeric` inside JSON throws unless cast to `text`.

### PGlite

Pass the [`PGlite`](https://www.npmjs.com/package/@electric-sql/pglite) instance, or the transaction it hands its callback:

`main.ts`:

```ts
import { PGlite } from "@electric-sql/pglite";
import { reylo } from "reylo/adapters/pglite";
import getUser from "./pg_get_user.sql";

const db = reylo(new PGlite("./pgdata"));
const user = await db.run(getUser, { id: 1 });
```

### Neon

Pass the `neon()` function to `reylo/adapters/neon`, which sends each query over HTTP. A `Pool` or `Client` holds a WebSocket, and goes to `reylo/adapters/pg`:

**HTTP**:

```ts
import { neon } from "@neondatabase/serverless";
import { reylo } from "reylo/adapters/neon";
import getUser from "./pg_get_user.sql";

const db = reylo(neon(process.env.DATABASE_URL!));
const user = await db.run(getUser, { id: 1 });
```

**WebSocket**:

```ts
import { Pool } from "@neondatabase/serverless";
import { reylo } from "reylo/adapters/pg";
import getUser from "./pg_get_user.sql";

const db = reylo(new Pool({ connectionString: process.env.DATABASE_URL! }));
const user = await db.run(getUser, { id: 1 });
```

Over HTTP, Neon supports [`.batch()`](https://reylo.dev/docs/typescript/api#batch) instead of `.transaction()`. A `Pool` supports transactions and streams.

An abort with `{ signal }` ends the HTTP request and rejects with `signal.reason` immediately, before Postgres answers. To avoid aborting a write that still commits, Reylo passes the signal only for `.readOnly` queries; writes run to completion. A `Pool` or `Client` checks the signal before sending only.

### `@vercel/postgres`

Pass its `sql` client to `reylo/adapters/pg`:

`main.ts`:

```ts
import { sql } from "@vercel/postgres";
import { reylo } from "reylo/adapters/pg";
import getUser from "./pg_get_user.sql";

const db = reylo(sql);
const user = await db.run(getUser, { id: 1 });
```

The package is deprecated on npm, but Reylo still runs on it, with `createPool()` and `createClient()` too.

### Drizzle Postgres

Pass its `Pool`, a `Connection`, or a transaction or savepoint taken from one:

`main.ts`:

```ts
import { Pool } from "drizzle-orm/postgres/client";
import { reylo } from "reylo/adapters/drizzle";
import getUser from "./pg_get_user.sql";

const db = reylo(new Pool({ url: process.env.DATABASE_URL! }));
const user = await db.run(getUser, { id: 1 });
```

Drizzle Postgres ships in `drizzle-orm` from 1.0.0-rc.6. On Neon, import from `drizzle-orm/postgres/client/neon-ws`, which connects over a WebSocket. Its HTTP clients, such as `neon-http`, aren't supported.

On a pool and its pooled connections, `{ signal }` sends a Postgres cancel request and rejects with `signal.reason` immediately. Reylo passes it only for `.readOnly` queries so a write can't still commit after rejecting; writes run to completion. An unpooled `connect()` connection checks the signal before sending only.

### Drizzle

Pass a Drizzle connection to the `reylo()` of the driver under it. To join a transaction Drizzle opened, wrap its `tx`:

`main.ts`:

```ts
import { drizzle } from "drizzle-orm/node-postgres";
import { reylo } from "reylo/adapters/pg";
import getUser from "./pg_get_user.sql";

const db = drizzle(process.env.DATABASE_URL!);
const user = await reylo(db).run(getUser, { id: 1 });

await db.transaction(async (tx) => {
  await reylo(tx).run(getUser, { id: 1 });
});
```

Each of Drizzle's drivers goes to an adapter under `reylo/adapters/`:

| Drizzle over | Adapter |
| --- | --- |
| `node-postgres` | `pg` |
| `neon-serverless` | `pg` |
| `vercel-postgres` | `pg` |
| `postgres-js` | `postgres` |
| `neon-http` | `neon` |
| `pglite` | `pglite` |
| `bun-sql` | `bun-sql` |
| [Drizzle Postgres](https://reylo.dev/docs/postgres#drizzle-postgres) | `drizzle` |

Cancellation with `{ signal }` follows the underlying driver.

### Knex

Pass a Knex instance over `pg`, or a transaction or savepoint taken from it. Each query runs on a connection from the instance's pool, or on the transaction's own:

`main.ts`:

```ts
import knex from "knex";
import { reylo } from "reylo/adapters/knex";
import getUser from "./pg_get_user.sql";

const db = reylo(knex({ client: "pg", connection: process.env.DATABASE_URL! }));
const user = await db.run(getUser, { id: 1 });
```

Cancellation with `{ signal }` follows the underlying driver. An abort also stops waiting for a connection from Knex's pool.

### Effect (preview)

Run a query inside an Effect with `effect(query, params)` from `reylo/effect` and `@effect/sql-pg`. It reads the `SqlClient` from context, and runs on the active transaction inside `sql.withTransaction()`:

`main.ts`:

```ts
import { Effect, Redacted } from "effect";
import { PgClient } from "@effect/sql-pg";
import { SqlClient } from "effect/sql";
import { effect } from "reylo/effect";
import getUser from "./pg_get_user.sql";

const db = PgClient.layer({ url: Redacted.make(process.env.DATABASE_URL!) });

const program = Effect.gen(function* () {
  const user = yield* effect(getUser, { id: 1 });
  const sql = yield* SqlClient.SqlClient;
  yield* sql.withTransaction(effect(getUser, { id: 1 }));
});

await Effect.runPromise(program.pipe(Effect.provide(db)));
```

Requires Effect 4.1.6 or later. Database errors fail the Effect with `SqlError`, while refused values and row-count mismatches are defects.

### Standard Query

Each imported query exposes its column decoders, cardinality and ordering under `query["~standard"].query`.

**Decoding each value once**

A driver that reads a result value by value can decode each value as it reads it. The query's Standard Query object lists its output `columns` in order. Each has a `name` and a `decode` that maps the column's text to its value. Its `output` takes the rows built that way, and returns the rows, the row or `null`, as the cardinality says. A driver never calls `decode` for NULL.

`main.ts`:

```ts
import paidOrders from "./pg_columns_orders.sql";

const { columns, output } = paidOrders["~standard"].query;
columns[2].decode("2026-10-22 14:46:00+02"); // "2026-10-22T12:46:00.000000Z"
output([{ id: 1n, total: "12.50", placed_at: "2026-10-22T12:46:00.000000Z" }]);
```

`pg_columns_orders.sql`:

```sql
select o.id, o.total, o.placed_at
from orders o
where o.paid
```

- **Cardinality.** The Standard Query object says how many rows its statement returns, as `cardinality`. So a driver can tell a list of rows from one value that's an array.

**Total order**

A query that orders by a unique key has a total order. No two rows tie, so the order is the same on every run. Reylo marks it as `ordered: true` on the Standard Query object and in its type.

- The key may be any non-null unique key of the result, selected or not. A `limit` or `offset` keeps the order total. A sort by an expression, a collation or anything that can change between runs, such as `random()`, breaks it.

`main.ts`:

```ts
import recentOrders from "./pg_ordered_orders.sql";

recentOrders["~standard"].query.ordered; // true
```

`pg_ordered_orders.sql`:

```sql
select o.total, u.name
from orders o
join users u on u.id = o.user_id
order by o.placed_at desc, o.id
```

### sqlx

In Rust, queries run on sqlx, on your own pool.

Through PgBouncer in transaction mode, turn on its prepared statements. Each query is prepared once per connection, under a name such as `sqlx_s_1`. A pooler can hand that name to another client. PgBouncer 1.21 and later keeps each client's statements apart:

`pgbouncer.ini`:

```ini
pool_mode = transaction
# keep each client's prepared statements
max_prepared_statements = 200
# sqlx sets extra_float_digits when it connects
ignore_startup_parameters = extra_float_digits
```

- Without `max_prepared_statements`, queries fail with errors such as `prepared statement "sqlx_s_1" does not exist`, and some return another statement's rows with no error at all.
- Turning off sqlx's statement cache with `statement_cache_capacity(0)` doesn't help, since sqlx still prepares each query under a name.
- Where you can't change the pooler's settings, `.extra_float_digits(None)` on sqlx's `PgConnectOptions` does what `ignore_startup_parameters` does.
- The attribute reads `DATABASE_URL` as the crate compiles, so point it at a direct connection, not the pooler.

## Migrations

Model your Postgres schema in `reylo/schema.sql`, generate non-blocking migrations, and deploy from the CLI or code:

```terminal
$ reylo migrate init
$ reylo migrate new add_bio
$ reylo migrate deploy --dry-run
```

Reylo Migrate diffs Postgres schemas and writes non-blocking migrations for indexes, constraints, and more ([Postgres migrations](https://reylo.dev/docs/migrate/postgres)).

## Limits

What Reylo can't type on Postgres, and what to do instead:

| Limit | Instead |
| --- | --- |
| A `rows(…)` or `row(…)` member whose name is longer than 63 bytes, which Postgres cuts and then reads from another key: it's an error | Rename the member, and for an insert its column |
| A `rows(…)` or `row(…)` member whose name starts with `reylo.` (in any case), reserved for Reylo's own columns and tables: it's an error | Rename the member, and for an insert its column |
| A function whose body Reylo can't read, such as PL/pgSQL, a body of several statements or a name with several overloads: it's typed from its declared `returns`, every column nullable, and returns `Row[]` | Write it as one statement in `language sql` |
| A function that writes, called in a subquery, once per row, or with a table's column as an argument: it's typed from its declared `returns` too | Call it alone, as in `select * from add_item(:sku)` or `select add_item_id(:sku) as id` |
| A `begin atomic` function named like the table it reads, with an argument named like one of that table's columns, such as `orgs(id int)`: it's typed from its declared `returns` too | Give the table an alias in the function's body |
| An array's dimensions, which Postgres doesn't track: Reylo types one, and `.run()` throws on a value of more, in a column, a row value's field or JSON your query builds | Select `to_jsonb(column)`, or `to_jsonb((column).field)` for a field, to read it as JSON, or set [`allow_nested_arrays: true`](https://reylo.dev/docs/configuration#allow_nested_arrays) |
| Whether an array's elements are `null` | Give an array column `check (array_position(tags, null) is null)`, and remove `null` elements from any other array before passing it back in |
| A row whose fields Postgres doesn't name, as `row(…)` builds, which comes back as text | Cast it to a composite type, or select it from a subquery that names its columns |
| A materialized view, which holds the rows of its last `refresh`: every column is nullable, and only its own unique indexes are keys | Create a unique index on it, and wrap a column that is never null in `coalesce` |
| The row an `insert`, `update` or `merge` writes through a view, or to a table with an `instead` rule, which need not pass the view's `where`: its `returning` columns are nullable | Write to the table itself |
| A query nested past 1,000 levels, about 164 subqueries deep | None: Reylo falls back to Postgres's own types, any number of rows and every column nullable. The query's hover says why |
| A statement other than a query, such as `create index` or `explain` | None: it returns nothing, or rows whose columns are all nullable, as Postgres reports |
| `copy … from stdin` and `copy … to stdout`, whose rows go through the connection | Run them through your driver |
| A file of several statements, such as a migration | Put each statement in a file of its own |
| A float or `cube` on Supabase, whose Postgres prints floats rounded (`extra_float_digits = 0`), so `0.1::float8 + 0.2` comes back `0.3` | Run `alter role postgres set extra_float_digits = 1` once; the role's later connections read exact values |

## Recipes

Each of these is one statement in place of code around one.

### Fill only what is still empty

To write each column only where it's still null, use `coalesce` in one statement. Two callers can't overwrite each other, and `returning` says what the row holds now:

```sql
update orders
set ships_on = coalesce(ships_on, :ships_on::date),
    receipt = coalesce(receipt, :receipt::bytea)
where id = :id and (ships_on is null or receipt is null)
returning id, ships_on, receipt
```

### Buckets with no gaps

To count by day with a row for each empty day, join a `generate_series` to the counts:

```sql
select
  day::date::text as day,
  count(o.id)::int as orders
from generate_series(
  :from::timestamptz,
  :to::timestamptz,
  '1 day'
) as day
left join orders o
  on o.placed_at >= day and o.placed_at < day + '1 day'
group by day
order by day
```

### An enum's labels as a type

A query you import only for its `Row` type never runs. It can give you each enum as a union:

`enums.ts`:

```ts
import type { Row } from "./pg_enums.sql";

export type UserRole = NonNullable<Row["role"]>;
//          ^? type UserRole = "admin" | "member"
```

`pg_enums.sql`:

```sql
select null::user_role as role
```
