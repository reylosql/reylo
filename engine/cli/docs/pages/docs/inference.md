# Inference

> "What Reylo infers from your SQL. Parameters, columns, nullability, cardinality and nested JSON shapes, from the live database's own analysis of each query."

Reylo prepares each statement on your live dev database without running it. It reads back the database's type descriptors and infers TypeScript types from them.

To inspect the raw analysis, run [`reylo analyze`](https://reylo.dev/docs/reylo/cli#reylo-analyze). On [ClickHouse](https://reylo.dev/docs/clickhouse), parameters and nullability come from the types you declare, so the rules below focus on Postgres, MySQL, SQLite, and SQL Server.

## Primitives

Each SQL type has one TypeScript type, the same on every driver.

Dates and times are ISO 8601 strings, never a `Date`, so they keep [full precision](https://reylo.dev/docs/postgres#dates-and-times). To read them as `Temporal` values, set [`js.codecs`](https://reylo.dev/docs/configuration#jscodecs).

**Postgres**

**TypeScript**

| SQL type | TypeScript |
| --- | --- |
| `smallint`, `integer`, `oid` | `number` |
| `bigint` | `bigint` |
| `real`, `double precision` | `number` |
| `numeric`, `money` | `string` |
| `text`, `varchar`, `char` | `string` |
| `boolean` | `boolean` |
| `uuid` | `string` |
| `date` | `string`, as `2026-10-20` |
| `timestamp` | `string`, as `2026-10-20T10:00:00.123456` |
| `timestamptz` | `string`, the instant in UTC, as `2026-10-20T08:00:00.123456Z` |
| `time`, `timetz` | `string` |
| `interval` | `string`, an ISO 8601 duration, as `P1DT2H3M4S` |
| `json`, `jsonb` | `Json`, any JSON value, unless [its schema or the query](https://reylo.dev/docs/inference#json) types it |
| `bytea` | `Uint8Array` |
| An array | an array of its element type, a `NULL` element `null` |
| An enum | the union of its labels |
| A domain | its base type |
| A row value of a table, a subquery or a composite type | an object of its fields |
| `point`, `box`, `circle` and the other geometric types | an object of its fields, as `{ x, y }` |
| A range | an object of its bounds, as `{ lower: 1, upper: 5, bounds: "[)" }`; a multirange an array of them |
| pgvector's `vector`, `halfvec` | `number[]` |
| `hstore` | `Record<string, string \| null>` |
| Every other type (`inet`, `cidr`, `tsvector`, `xml`, …) | a `string`, as the database writes it |

**MySQL**

**TypeScript**

| SQL type | TypeScript |
| --- | --- |
| `TINYINT`, `SMALLINT`, `MEDIUMINT`, `INT`, `YEAR` | `number` |
| `BOOLEAN` (a `TINYINT(1)`), `BIT(1)` | `boolean` |
| A comparison, `IS NULL`, `IN`, `BETWEEN`, `LIKE`, `EXISTS`, `NOT`, `AND`, `OR` | `boolean` |
| `BIGINT`, `count(*)` | `bigint` |
| `DECIMAL` | `string` |
| `FLOAT`, `DOUBLE` | `number` |
| `CHAR`, `VARCHAR`, `TEXT` | `string` |
| `ENUM` | the union of its labels |
| `SET` | a `Set` of its labels |
| `DATE` | `string`, as `2026-10-20` |
| `DATETIME`, `TIMESTAMP` | `string`, as `2026-10-20T10:00:00.123` |
| `TIME` | `string` |
| `JSON` | `Json`, any JSON value, unless [its schema or the query](https://reylo.dev/docs/inference#json) types it |
| `BINARY`, `VARBINARY`, `BLOB`, `BIT` wider than 1 | `Uint8Array` |
| `VECTOR` | `number[]` |

**SQLite**

**TypeScript**

| Declared type | TypeScript |
| --- | --- |
| `INTEGER`, `INT`, `count(*)` | `number` |
| `BIGINT`, `INT8`, `UNSIGNED BIG INT` | `bigint` |
| `REAL` | `number` |
| `TEXT` | `string` |
| `BLOB` | `Uint8Array` |
| `BOOLEAN`, `BOOL` | `boolean` |
| A comparison, `IS NULL`, `IN`, `BETWEEN`, `LIKE`, `EXISTS`, `NOT`, `AND`, `OR` | `boolean` |
| `NUMERIC`, `DATE`, `DATETIME` | `number \| string` |
| No type, or `ANY` in a `STRICT` table | `unknown` |
| `json_object(…)`, `json_group_array(…)` | [the object or array it builds](https://reylo.dev/docs/inference#json) |

**ClickHouse**

**TypeScript**

| SQL type | TypeScript |
| --- | --- |
| `Int8`, `Int16`, `Int32`, `UInt8`, `UInt16`, `UInt32` | `number` |
| `Int64` to `Int256`, `UInt64` to `UInt256`, `count()` | `bigint` |
| `Float32`, `Float64`, `BFloat16` | `number` |
| `Decimal` | `string` |
| `String`, `FixedString` | `string` |
| `Bool` | `boolean` |
| `UUID`, `IPv4`, `IPv6` | `string` |
| `Date`, `Date32` | `string`, as `2026-10-20` |
| `DateTime`, `DateTime64` | `string`, the instant in UTC, as `2026-10-20T08:00:00.123Z` |
| `Enum8`, `Enum16` | the union of its labels |
| `Array(T)` | an array of its element type |
| `Tuple(…)` | a tuple, or an object of its fields where they have names |
| `Map(K, V)` | an array of `{ key, value }` pairs |
| `Nullable(T)` | `T \| null` |
| `LowCardinality(T)` | the type of `T` |
| `JSON`, `Dynamic`, `AggregateFunction`, an interval, `Time`, `Time64` | not yet: select it as [a type Reylo reads](https://reylo.dev/docs/clickhouse#unread-types) |

**SQL Server**

**TypeScript**

| SQL type | TypeScript |
| --- | --- |
| `tinyint`, `smallint`, `int`, `count(*)` | `number` |
| `bigint`, `count_big(*)` | `bigint` |
| `bit` | `boolean` |
| `decimal`, `numeric`, `money`, `smallmoney` | `string` |
| `float`, `real` | `number` |
| `char`, `varchar`, `nchar`, `nvarchar`, `text`, `ntext`, `xml` | `string` |
| `binary`, `varbinary`, `image`, `rowversion` | `Uint8Array` |
| `uniqueidentifier` | `string`, in capitals |
| `date` | `string`, as `2026-10-20` |
| `time` | `string` |
| `datetime2`, `datetime`, `smalldatetime` | `string`, as `2026-10-20T10:00:00.123` |
| `datetimeoffset` | `string`, with the offset it was written with, as `2026-10-20T10:00:00.123+05:30` |
| A `for json` subquery, `json_object(…)`, `json_array(…)` | [the object or array it builds](https://reylo.dev/docs/inference#json) |

Each database's page has every rule and edge case: [Postgres](https://reylo.dev/docs/postgres#data-types), [MySQL](https://reylo.dev/docs/mysql#data-types), [SQLite](https://reylo.dev/docs/sqlite#data-types), [ClickHouse](https://reylo.dev/docs/clickhouse#data-types), and [SQL Server](https://reylo.dev/docs/sqlserver#data-types).

## Named parameters

Name a parameter with a colon (or `@name` on SQL Server). Reylo infers its type from where it's used, and compiles it to your database's own placeholder:

Postgres, MySQL and SQLite:

```sql
update users
set name = :name
where id = :id
```

```ts
// Params
{ name: string; id: number }
// Returns
void
```

## Casts

Where the query doesn't pin down a parameter's type, cast it. Reylo compiles the cast to each database's own:

Postgres, MySQL and SQLite:

```sql
select id, name
from users
where name like concat('%', :q::text, '%')
```

```ts
// Params
{ q: string }
// Returns
{ id: number; name: string }[]
```

Where nothing gives a parameter a type:

**When a parameter's type cannot be inferred**

It's an error that says to [cast it](https://reylo.dev/docs/inference#casts), unless [`allow_untyped_params: true`](https://reylo.dev/docs/configuration#allow_untyped_params) types it `unknown`.

**Postgres**

Postgres types a parameter from its context. A bare `select :x` is a `string`, and `select :x is null` needs a cast.

**MySQL**

A bare `select :x` is a `string`. Beside a bare `NULL`, like `greatest(null, :x)` or `coalesce(:x, null, 1)`, MySQL types `:x` as a binary string. Inside an aggregate, a `case` without `else` like `min(case when id = 1 then :x end)` types the column as binary too. So the same query returns bytes on one driver and text on another.

Reylo reports an error there, even with `allow_untyped_params: true`. Write MySQL's own `cast()` instead of `:x::text`, which compiles to a bare placeholder:

```sql
select greatest(null, cast(:x as char))
```

Use `cast(:x as binary)` or `:x::binary` when the parameter should be bytes.

**SQLite**

A bare `select :x` has no type until a cast gives it one. Neither does an argument of a table-valued function, except `json_each` and `json_tree`:

```sql
select length(:text::text) as n
```

A function your application registers fails the type check. Reylo prepares the statement in its own SQLite, which doesn't have it. Apply that function in TypeScript instead.

**ClickHouse**

ClickHouse infers no parameter types. Declare each one as `{x:String}` or `:x::String`; a bare `:x` is an error.

**SQL Server**

SQL Server types a parameter from its context, and a bare `select @x` is an error until a cast types it:

```sql
select len(@text::text) as n
```

## Column types

Each selected column takes its type and nullability from the schema:

Postgres and MySQL:

```sql
select id, name
from users
where role = :role
```

```ts
// Params
{ role: "admin" | "member" }
// Returns
{ id: number; name: string }[]
```

SQLite:

```sql
select id, name
from users
where role = :role
```

```ts
// Params
{ role: string }
// Returns
{ id: number; name: string }[]
```

## Left joins

A left join makes the joined table's columns nullable:

Postgres:

```sql
select u.name, s.post_count
from users u
left join (
  select user_id, count(*)::int as post_count
  from posts
  group by user_id
) s on s.user_id = u.id
```

```ts
// Params
void
// Returns
{ name: string; post_count: number | null }[]
```

MySQL:

```sql
select u.name, s.post_count
from users u
left join (
  select user_id, count(*) as post_count
  from posts
  group by user_id
) s on s.user_id = u.id
```

```ts
// Params
void
// Returns
{ name: string; post_count: bigint | null }[]
```

SQLite:

```sql
select u.name, s.post_count
from users u
left join (
  select user_id, count(*) as post_count
  from posts
  group by user_id
) s on s.user_id = u.id
```

```ts
// Params
void
// Returns
{ name: string; post_count: number | null }[]
```

A test in the `where` that fails on null, like a comparison, makes the whole joined row non-null:

Postgres:

```sql
select u.name, s.post_count
from users u
left join (
  select user_id, count(*)::int as post_count
  from posts
  group by user_id
) s on s.user_id = u.id
where s.post_count >= :min::int
```

```ts
// Params
{ min: number }
// Returns
{ name: string; post_count: number }[]
```

MySQL:

```sql
select u.name, s.post_count
from users u
left join (
  select user_id, count(*) as post_count
  from posts
  group by user_id
) s on s.user_id = u.id
where s.post_count >= :min::int
```

```ts
// Params
{ min: number }
// Returns
{ name: string; post_count: bigint }[]
```

SQLite:

```sql
select u.name, s.post_count
from users u
left join (
  select user_id, count(*) as post_count
  from posts
  group by user_id
) s on s.user_id = u.id
where s.post_count >= :min::int
```

```ts
// Params
{ min: number }
// Returns
{ name: string; post_count: number }[]
```

## Computed columns

Reylo infers which computed columns can never be null:

Postgres and MySQL:

```sql
select u.name,
  coalesce(u.email, '') as email,
  exists (select 1 from posts p where p.user_id = u.id) as has_posts
from users u
where u.role = :role
```

```ts
// Params
{ role: "admin" | "member" }
// Returns
{ name: string; email: string; has_posts: boolean }[]
```

SQLite:

```sql
select u.name,
  coalesce(u.email, '') as email,
  exists (select 1 from posts p where p.user_id = u.id) as has_posts
from users u
where u.role = :role
```

```ts
// Params
{ role: string }
// Returns
{ name: string; email: string; has_posts: boolean }[]
```

## Nullable parameters

To accept null or make a parameter optional, cast it to `nullable(…)`. Leaving it out passes `null`:

Postgres, MySQL and SQLite:

```sql
select id, title
from posts
where user_id = coalesce(:user_id::nullable(int), user_id)
```

```ts
// Params
{ user_id?: number | null }
// Returns
{ id: number; title: string }[]
```

A parameter written directly into a nullable column without a cast is also nullable and optional:

Postgres, MySQL and SQLite:

```sql
insert into users (name, email) values (:name, :email)
```

```ts
// Params
{ name: string; email?: string | null }
// Returns
void
```

ClickHouse:

```sql
INSERT INTO users (id, name, email)
VALUES ({id:UInt32}, {name:String}, {email:Nullable(String)})
```

```ts
// Params
{ id: number; name: string; email?: string | null }
// Returns
void
```

Both rules follow the same runtime and type-checking contract:

- **Any type works inside `nullable(…)`.** Cast primitives (`:id::nullable(int)`), enums (`:role::nullable(user_role)`), arrays (`:tags::nullable(text[])`), or typed JSON (`:meta::nullable(jsonb('{…}'))`). On ClickHouse, declare `{name:Nullable(T)}`.
- **Nullable parameters are optional in `.run()`.** TypeScript marks them optional (`user_id?: number | null`), and omitting the key or passing `undefined` binds `NULL`.
- **Other parameters never accept `null`.** Writing `coalesce(:x, col)` or `:x is null` does not make `:x` nullable on its own, and any cast other than `nullable(…)` (such as `:email::text`) makes a column write required. Non-nullable parameters reject `null` and omission at compile time and throw in `.run()`.
- **JSON `null` vs SQL `NULL`.** A non-nullable JSON parameter reads `null` as JSON's `null`. Cast it to `nullable(jsonb)` or `nullable(json)` to pass SQL `NULL` instead.

## Dynamic sorting

To pick the sort order at run time, order by a `case` on a parameter:

Postgres, MySQL and SQLite:

```sql
select id, name
from users
order by
  case when :sort::text = 'name' then name end,
  case when :sort::text = 'newest' then created_at end desc,
  id
```

```ts
// Params
{ sort: string }
// Returns
{ id: number; name: string }[]
```

## Dynamic filtering

To filter a list by a form's values, pass them as one [JSON parameter](https://reylo.dev/docs/inference#typed-json). Reylo checks it against its schema before the query runs:

Postgres:

```sql
with input as (
  select f ->> 'q' as q, (f ->> 'author_id')::int as author_id, f ->> 'status' as status, f ->> 'sort' as sort
  from (select :filters::jsonb('{
    "type": "object",
    "properties": {
      "q": { "type": "string", "maxLength": 100, "default": "" },
      "author_id": { "type": "integer" },
      "status": { "enum": ["published", "draft", "all"], "default": "all" },
      "sort": { "enum": ["newest", "oldest", "title"], "default": "newest" }
    },
    "additionalProperties": false
  }') as f) as f
)
select p.id, p.title, u.name as author
from input, posts p
join users u on u.id = p.user_id
where p.title like concat('%', input.q, '%')
  and (input.author_id is null or p.user_id = input.author_id)
  and case input.status
    when 'published' then p.published_at is not null
    when 'draft' then p.published_at is null
    else true
  end
order by
  case when input.sort = 'title' then p.title end,
  case when input.sort = 'oldest' then p.id end,
  p.id desc
```

```ts
// Params
{
  filters: {
    q?: string;
    author_id?: number | bigint;
    status?: "published" | "draft" | "all";
    sort?: "newest" | "oldest" | "title";
  };
}
// Returns
{ id: number; title: string; author: string }[]
```

MySQL:

```sql
with input as (
  select f ->> '$.q' as q, f ->> '$.author_id' as author_id, f ->> '$.status' as status, f ->> '$.sort' as sort
  from (select :filters::json('{
    "type": "object",
    "properties": {
      "q": { "type": "string", "maxLength": 100, "default": "" },
      "author_id": { "type": "integer" },
      "status": { "enum": ["published", "draft", "all"], "default": "all" },
      "sort": { "enum": ["newest", "oldest", "title"], "default": "newest" }
    },
    "additionalProperties": false
  }') as f) as f
)
select p.id, p.title, u.name as author
from input, posts p
join users u on u.id = p.user_id
where p.title like concat('%', input.q, '%')
  and (input.author_id is null or p.user_id = input.author_id)
  and case input.status
    when 'published' then p.published_at is not null
    when 'draft' then p.published_at is null
    else true
  end
order by
  case when input.sort = 'title' then p.title end,
  case when input.sort = 'oldest' then p.id end,
  p.id desc
```

```ts
// Params
{
  filters: {
    q?: string;
    author_id?: number | bigint;
    status?: "published" | "draft" | "all";
    sort?: "newest" | "oldest" | "title";
  };
}
// Returns
{ id: number; title: string; author: string }[]
```

SQLite:

```sql
with input as (
  select f ->> '$.q' as q, f ->> '$.author_id' as author_id, f ->> '$.status' as status, f ->> '$.sort' as sort
  from (select :filters::json('{
    "type": "object",
    "properties": {
      "q": { "type": "string", "maxLength": 100, "default": "" },
      "author_id": { "type": "integer" },
      "status": { "enum": ["published", "draft", "all"], "default": "all" },
      "sort": { "enum": ["newest", "oldest", "title"], "default": "newest" }
    },
    "additionalProperties": false
  }') as f)
)
select p.id, p.title, u.name as author
from input, posts p
join users u on u.id = p.user_id
where p.title like concat('%', input.q, '%')
  and (input.author_id is null or p.user_id = input.author_id)
  and case input.status
    when 'published' then p.published_at is not null
    when 'draft' then p.published_at is null
    else true
  end
order by
  case when input.sort = 'title' then p.title end,
  case when input.sort = 'oldest' then p.id end,
  p.id desc
```

```ts
// Params
{
  filters: {
    q?: string;
    author_id?: number | bigint;
    status?: "published" | "draft" | "all";
    sort?: "newest" | "oldest" | "title";
  };
}
// Returns
{ id: number; title: string; author: string }[]
```

A filter left out takes its default. One with no default, like the author, is null, which turns it off:

```ts
import searchPosts from "./search_posts.sql";

// POST /posts/search with { "q": "sql", "status": "draft" }
const posts = await searchPosts.run(db, { filters: await request.json() });
```

Each filter read with `->>` is a value the database can plan with. On Postgres and MySQL, a filter left out drops out of the plan, and one given can use an index.

> **Indexes.** A given filter can use an index on Postgres only when each run is planned with its values. Every Postgres driver plans each run, except postgres.js and Bun.sql, and Drizzle over them. Create those clients with `connection: { plan_cache_mode: "force_custom_plan" }` ([postgres.js](https://reylo.dev/docs/postgres#postgresjs)). Without it, Postgres can switch to a full-table scan after five runs. MySQL plans each run. SQLite reads every row for this query. Add optional filters with `.extend()` instead to keep the index ([Dynamic queries](https://reylo.dev/docs/typescript#dynamic-queries)). Turso's engine doesn't merge `.extend()` subqueries yet, so join a `select` per case with `union all` there. SQL Server keeps one plan whatever the values, so it reads every row too, unless the statement ends with `option (recompile)`, which plans each run with its values.

## Unique keys

Reylo infers each query's cardinality, how many rows it returns. A query that matches a unique key returns one row or null:

```sql
-- Schema (Postgres)
create table users (
  id serial primary key,
  name text not null,
  email text unique
);
```

```sql
-- Schema (MySQL)
create table users (
  id int auto_increment primary key,
  name text not null,
  email varchar(255) unique
);
```

```sql
-- Schema (SQLite)
create table users (
  id integer primary key,
  name text not null,
  email text unique
) strict;
```

Postgres, MySQL and SQLite:

```sql
select id, name
from users
where email = :email::text
```

```ts
// Params
{ email: string }
// Returns
{ id: number; name: string } | null
```

What counts as a key:

**Which matches count as a key, in each dialect**

**Postgres**

Also a key match:

- a join on the joined table's key
- a key equal to a subquery's value, or `in` a subquery of one row
- a unique index on an expression or with a `where`
- a `distinct` or `group by` over values the `where` pins
- a subquery, a `with` query or a view that keeps a key

**MySQL**

Also a key match:

- a join on the joined table's numeric key
- a numeric key equal to a subquery's numeric value, or `in` a subquery of one row
- a `distinct` or `group by` over values the `where` pins
- a derived table, a `with` query or a view that keeps a key

A unique index on an expression gives `many`.

**SQLite**

Also a key match:

- a join on the joined table's key
- a key equal to a subquery's value, or `in` a subquery of one row
- a `distinct` or `group by` over values the `where` pins
- a subquery, a `with` query or a view that keeps a key

A unique index on an expression or with a `where` gives `many`.

**ClickHouse**

No match is a key: ClickHouse enforces no unique key, and a table's primary key is the order its rows are stored in. Only a `LIMIT 1` or an aggregate with no `GROUP BY` bounds a result ([Cardinality](https://reylo.dev/docs/clickhouse#cardinality)).

**SQL Server**

Also a key match:

- a `top 1`, `top (1)`, or `fetch next 1 rows only`
- a subquery or a `with` query that keeps a key

A key column SQL Server converts to compare it, such as a `varchar` key compared with a number, gives `many`, and so does a filtered unique index or one SQL Server has disabled.

At run time, `.run()` throws rather than return a row count its type rules out.

## Aggregates

An aggregate without a group by returns exactly one row:

Postgres:

```sql
select count(*)::int as posts
from posts
where user_id = :user_id::int
```

```ts
// Params
{ user_id: number }
// Returns
{ posts: number }
```

MySQL:

```sql
select count(*) as posts
from posts
where user_id = :user_id::int
```

```ts
// Params
{ user_id: number }
// Returns
{ posts: bigint }
```

SQLite:

```sql
select count(*) as posts
from posts
where user_id = :user_id::int
```

```ts
// Params
{ user_id: number }
// Returns
{ posts: number }
```

A rollup adds a row for the total, whose grouped column is null:

Postgres:

```sql
select user_id, count(*)::int as posts
from posts
group by rollup (user_id)
order by user_id
```

```ts
// Params
void
// Returns
{ user_id: number | null; posts: number }[]
```

MySQL:

```sql
select user_id, count(*) as posts
from posts
group by user_id with rollup
order by user_id
```

```ts
// Params
void
// Returns
{ user_id: bigint | null; posts: bigint }[]
```

## Single values

A column with no name returns its values instead of rows:

Postgres:

```sql
select count(*)::int
from posts
where user_id = :user_id::int
```

```ts
// Params
{ user_id: number }
// Returns
number
```

MySQL:

```sql
select count(*)
from posts
where user_id = :user_id::int
```

```ts
// Params
{ user_id: number }
// Returns
bigint
```

SQLite:

```sql
select count(*)
from posts
where user_id = :user_id::int
```

```ts
// Params
{ user_id: number }
// Returns
number
```

An expression without an `as` alias has no column name, and generated names differ by database and driver. Add an `as` to get rows back, as in the [query above](https://reylo.dev/docs/inference#aggregates). A column read as it is, like `select id`, already has a name and keeps its rows.

- Where such a value may be null and the query may also match no row, `null` stands for both. Name the column to tell them apart.
- Among several columns, a made-up name like `count(*)` or `?column?` is a type error. Name the column with `as`.

## Window functions

Reylo types each window function:

Postgres and MySQL:

```sql
select id, title,
  row_number() over w as n,
  lag(title) over w as prev_title
from posts
window w as (partition by user_id order by id)
```

```ts
// Params
void
// Returns
{
  id: number;
  title: string;
  n: bigint;
  prev_title: string | null;
}[]
```

SQLite:

```sql
select id, title,
  row_number() over w as n,
  lag(title) over w as prev_title
from posts
window w as (partition by user_id order by id)
```

```ts
// Params
void
// Returns
{
  id: number;
  title: string;
  n: number;
  prev_title: string | null;
}[]
```

## Subqueries

Compute a column from related rows with a subquery:

Postgres:

```sql
select
  u.name,
  (select count(*)::int from posts
    where user_id = u.id) as post_count,
  (select max(published_at) from posts
    where user_id = u.id) as last_posted_at
from users u
```

```ts
// Params
void
// Returns
{
  name: string;
  post_count: number;
  last_posted_at: string | null;
}[]
```

MySQL:

```sql
select
  u.name,
  (select count(*) from posts
    where user_id = u.id) as post_count,
  (select max(published_at) from posts
    where user_id = u.id) as last_posted_at
from users u
```

```ts
// Params
void
// Returns
{
  name: string;
  post_count: bigint;
  last_posted_at: string | null;
}[]
```

SQLite:

```sql
select
  u.name,
  (select count(*) from posts
    where user_id = u.id) as post_count,
  (select max(published_at) from posts
    where user_id = u.id) as last_posted_at
from users u
```

```ts
// Params
void
// Returns
{
  name: string;
  post_count: number;
  last_posted_at: string | null;
}[]
```

Run unrelated subqueries side by side, in one query and one round trip. With no `from`, the query returns exactly one row, and `.run()` resolves to it:

Postgres:

```sql
-- the latest posts
with recent as (select id, title from posts order by id desc limit :limit::int)
select
  (select count(*)::int from users) as user_count,
  (select count(*)::int from posts) as post_count,
  (
    select coalesce(jsonb_agg(jsonb_build_object(
      'id', r.id,
      'title', r.title
    )), '[]')
    from recent r
  ) as recent_posts
```

```ts
// Params
{ limit: number }
// Returns
{
  user_count: number;
  post_count: number;
  recent_posts: { id: number; title: string }[];
}
```

MySQL:

```sql
-- the latest posts
with recent as (select id, title from posts order by id desc limit :limit::int)
select
  (select count(*) from users) as user_count,
  (select count(*) from posts) as post_count,
  (
    select coalesce(json_arrayagg(json_object(
      'id', r.id,
      'title', r.title
    )), json_array())
    from recent r
  ) as recent_posts
```

```ts
// Params
{ limit: number }
// Returns
{
  user_count: bigint;
  post_count: bigint;
  recent_posts: { id: number; title: string }[];
}
```

SQLite:

```sql
-- the latest posts
with recent as (select id, title from posts order by id desc limit :limit::int)
select
  (select count(*) from users) as user_count,
  (select count(*) from posts) as post_count,
  (
    select json_group_array(json_object(
      'id', r.id,
      'title', r.title
    ))
    from recent r
  ) as recent_posts
```

```ts
// Params
{ limit: number }
// Returns
{
  user_count: number;
  post_count: number;
  recent_posts: { id: number; title: string }[];
}
```

## Returning rows

An insert that returns its row resolves to exactly that row:

Postgres and SQLite:

```sql
insert into users (name)
values (:name)
returning id, name, created_at
```

```ts
// Params
{ name: string }
// Returns
{ id: number; name: string; created_at: string }
```

So does an upsert, whether it inserts the row or updates it:

Postgres and SQLite:

```sql
insert into users (name, email)
-- the cast makes email required, though its column takes null
values (:name, :email::text)
on conflict (email) do update
  set name = excluded.name
returning id, name
```

```ts
// Params
{ name: string; email: string }
// Returns
{ id: number; name: string }
```

A column the write sets to a value that is never null returns that value, so it isn't null either:

Postgres:

```sql
update posts
set published_at = now()
where id = :id::int
returning id, published_at
```

```ts
// Params
{ id: number }
// Returns
{ id: number; published_at: string } | null
```

SQLite:

```sql
update posts
set published_at = current_timestamp
where id = :id::int
returning id, published_at
```

```ts
// Params
{ id: number }
// Returns
{ id: number; published_at: string } | null
```

On Postgres 18, an update can return its values from before and after, as `old` and `new`:

Postgres:

```sql
update users
set name = :name
where id = :id
returning old.name as old_name, new.name as new_name
```

```ts
// Params
{ name: string; id: number }
// Returns
{ old_name: string; new_name: string } | null
```

## Enums

A text column whose check constraint lists its values is a union of them, as a Postgres enum is:

```sql
-- Schema
create table events (
  id serial primary key,
  kind text not null check (kind in ('click', 'key'))
);
```

Postgres:

```sql
-- hover events: kind's check constraint lists its values
select id, kind
from events
order by id desc
limit :limit::int
```

```ts
// Params
{ limit: number }
// Returns
{ id: number; kind: "click" | "key" }[]
```

So is a column the query fills with constants, each arm of a `union all` adding its own:

Postgres and SQLite:

```sql
select 'user' as kind, id, name as label from users
union all
select 'post', id, title from posts
```

```ts
// Params
void
// Returns
{ kind: "user" | "post"; id: number; label: string }[]
```

MySQL:

```sql
select 'user' as kind, id, name as label from users
union all
select 'post', id, title from posts
```

```ts
// Params
void
// Returns
{ kind: "user" | "post"; id: bigint; label: string }[]
```

## JSON aggregation

Type information bubbles up through JSON aggregation:

Postgres:

```sql
select u.name,
  jsonb_agg(jsonb_build_object('id', p.id, 'title', p.title)) as posts
from users u
join posts p on p.user_id = u.id
where p.published_at > :since
group by u.id
```

```ts
// Params
{ since: string }
// Returns
{ name: string; posts: { id: number; title: string }[] }[]
```

MySQL:

```sql
select u.name,
  json_arrayagg(json_object('id', p.id, 'title', p.title)) as posts
from users u
join posts p on p.user_id = u.id
where p.published_at > :since
group by u.id
```

```ts
// Params
{ since: string }
// Returns
{ name: string; posts: { id: number; title: string }[] }[]
```

SQLite:

```sql
select u.name,
  json_group_array(json_object('id', p.id, 'title', p.title)) as posts
from users u
join posts p on p.user_id = u.id
where p.published_at > :since
group by u.id
```

```ts
// Params
{ since: string }
// Returns
{ name: string; posts: { id: number; title: string }[] }[]
```

## Nested fetching

Fetch each row's related rows with a subquery. Postgres collects them into an array of rows, MySQL and SQLite into JSON, SQL Server with `for json path`, and Reylo types every field:

Postgres:

```sql
select u.id, u.name,
  -- every post, as an array
  array(
    select p from (
      select id, title from posts where user_id = u.id order by id
    ) p
  ) as posts,
  -- the latest post, or null
  (
    select p from (
      select id, title from posts
      where user_id = u.id
      order by published_at desc nulls last
      limit 1
    ) p
  ) as latest_post
from users u
where u.id = :id::int
```

```ts
// Params
{ id: number }
// Returns
{
  id: number;
  name: string;
  posts: { id: number; title: string }[];
  latest_post: { id: number; title: string } | null;
} | null
```

MySQL:

```sql
select u.id, u.name,
  -- every post, as an array
  (
    select coalesce(json_arrayagg(json_object(
      'id', p.id,
      'title', p.title
    )), json_array())
    from posts p
    where p.user_id = u.id
  ) as posts,
  -- the latest post, or null
  (
    select json_object('id', p.id, 'title', p.title)
    from posts p
    where p.user_id = u.id
    order by p.published_at desc
    limit 1
  ) as latest_post
from users u
where u.id = :id::int
```

```ts
// Params
{ id: number }
// Returns
{
  id: number;
  name: string;
  posts: { id: number; title: string }[];
  latest_post: { id: number; title: string } | null;
} | null
```

SQLite:

```sql
select u.id, u.name,
  -- every post, as an array
  (
    select json_group_array(json_object(
      'id', p.id,
      'title', p.title
    ))
    from posts p
    where p.user_id = u.id
  ) as posts,
  -- the latest post, or null
  (
    select json_object('id', p.id, 'title', p.title)
    from posts p
    where p.user_id = u.id
    order by p.published_at desc nulls last
    limit 1
  ) as latest_post
from users u
where u.id = :id::int
```

```ts
// Params
{ id: number }
// Returns
{
  id: number;
  name: string;
  posts: { id: number; title: string }[];
  latest_post: { id: number; title: string } | null;
} | null
```

On Postgres, each field of an array of rows is read as a column is, so a `bigint` stays exact. [Inside JSON, values can differ](https://reylo.dev/docs/postgres#json). JSON is still smaller for rows nested three levels deep that hold JSON documents. A row's text escapes the quotes inside it at every level:

Postgres:

```sql
select u.id,
  (
    select coalesce(jsonb_agg(p), '[]')
    from (select id, title from posts where user_id = u.id order by id) p
  ) as posts
from users u
```

```ts
// Params
void
// Returns
{ id: number; posts: { id: number; title: string }[] }[]
```

## JSON Schema

Declare a JSON Schema, and Reylo types the JSON it describes. A JSON column declares one in a check constraint:

```sql
-- Schema (Postgres)
create extension if not exists pg_jsonschema;

create table events (
  id serial primary key,
  payload jsonb not null check (jsonb_matches_schema('{
    "type": "object",
    "properties": {
      "x": { "type": "integer" },
      "y": { "type": "integer" }
    },
    "required": ["x", "y"],
    "additionalProperties": false
  }', payload))
);
```

```sql
-- Schema (MySQL)
create table events (
  id int auto_increment primary key,
  payload json not null check (json_schema_valid('{
    "type": "object",
    "properties": {
      "x": { "type": "integer" },
      "y": { "type": "integer" }
    },
    "required": ["x", "y"],
    "additionalProperties": false
  }', payload))
);
```

Postgres and MySQL:

```sql
-- hover events: payload's type comes from its JSON Schema
select id, payload
from events
where id = :id::int
```

```ts
// Params
{ id: number }
// Returns
{ id: number; payload: { x: number; y: number } } | null
```

## JSON parameters

A JSON parameter declares its schema in its cast. Reylo infers the parameter's type from it:

Postgres, MySQL and SQLite:

```sql
insert into events (kind, payload)
values ('click', :payload::json('{
  "type": "object",
  "properties": {
    "x": { "type": "integer" },
    "y": { "type": "integer" },
    "button": { "type": "string", "enum": ["left", "right"] }
  },
  "required": ["x", "y"]
}'))
```

```ts
// Params
{
  payload: {
    x: number | bigint;
    y: number | bigint;
    button?: "left" | "right";
  };
}
// Returns
void
```

Reylo also checks the value against the schema when you call `.run()`:

```ts
import recordClick from "./record_click.sql";

// type-checks, but .run() rejects it: x must be an integer
await recordClick.run(db, { payload: { x: 1.5, y: 20 } });
```

An integer also takes a `bigint`, which stays exact past 2^53:

```ts
import recordClick from "./record_click.sql";

await recordClick.run(db, { payload: { x: 9007199254740993n, y: 20 } });

// .run() rejects a number past 2^53, which JavaScript has already rounded
await recordClick.run(db, { payload: { x: 9007199254740993, y: 20 } });
```

A schema can nest objects and arrays, and check every value in them:

```sql
-- Schema (Postgres)
create table orders (
  id serial primary key,
  details jsonb not null
);
```

```sql
-- Schema (MySQL)
create table orders (
  id int auto_increment primary key,
  details json not null
);
```

```sql
-- Schema (SQLite)
create table orders (
  id integer primary key,
  details text not null
) strict;
```

Postgres, MySQL and SQLite:

```sql
insert into orders (details)
values (:order::json('{
  "type": "object",
  "properties": {
    "customer": { "type": "string", "format": "email" },
    "items": {
      "type": "array",
      "minItems": 1,
      "items": {
        "type": "object",
        "properties": {
          "sku": { "type": "string", "pattern": "^[A-Z]{3}-[0-9]{4}$" },
          "qty": { "type": "integer", "minimum": 1 }
        },
        "required": ["sku", "qty"]
      }
    },
    "shipping": { "enum": ["standard", "express"] }
  },
  "required": ["customer", "items"]
}'))
```

```ts
// Params
{
  order: {
    customer: string;
    items: { sku: string; qty: number | bigint }[];
    shipping?: "standard" | "express";
  };
}
// Returns
void
```

A JSON parameter written to a schema-checked column takes that schema as its type, with no cast:

```sql
-- Schema
create extension if not exists pg_jsonschema;

create table events (
  id serial primary key,
  payload jsonb not null check (jsonb_matches_schema('{
    "type": "object",
    "properties": {
      "x": { "type": "integer" },
      "y": { "type": "integer" }
    },
    "required": ["x", "y"],
    "additionalProperties": false
  }', payload))
);
```

Postgres:

```sql
insert into events (payload)
values (:payload)
```

```ts
// Params
{ payload: { x: number | bigint; y: number | bigint } }
// Returns
void
```

## Filtering by a list

Pass the list as one parameter:

Postgres:

```sql
select id, name from users where id = any(:ids::int[])
```

```ts
// Params
{ ids: number[] }
// Returns
{ id: number; name: string }[]
```

MySQL:

```sql
-- MySQL has no array type, so the list is a JSON parameter
with input as (
  select :ids::json('{
    "type": "array",
    "items": { "type": "integer" }
  }') as ids
)
select id, name from users
where id in (
  select j.id from input, json_table(input.ids, '$[*]' columns (
    id int path '$'
  )) as j
)
```

```ts
// Params
{ ids: (number | bigint)[] }
// Returns
{ id: number; name: string }[]
```

SQLite:

```sql
-- SQLite has no array type, so the list is a JSON parameter
with input as (
  select :ids::json('{
    "type": "array",
    "items": { "type": "integer" }
  }') as ids
)
select id, name from users
where id in (select j.value from input, json_each(input.ids) as j)
```

```ts
// Params
{ ids: (number | bigint)[] }
// Returns
{ id: number; name: string }[]
```

## Bulk inserts

Pass the rows as one [JSON parameter](https://reylo.dev/docs/inference#typed-json). The schema in its cast types them, and Reylo checks every row before the statement runs:

Postgres:

```sql
with input as (
  select :users::jsonb('{
    "type": "array",
    "maxItems": 1000,
    "items": {
      "type": "object",
      "properties": {
        "name": { "type": "string" },
        "email": { "type": ["string", "null"], "format": "email" }
      },
      "required": ["name"]
    }
  }') as users
)
insert into users (name, email)
select u.name, u.email
from input, jsonb_to_recordset(input.users) as u(name text, email text)
returning id
```

```ts
// Params
{ users: { name: string; email?: string | null }[] }
// Returns
{ id: number }[]
```

MySQL:

```sql
insert into users (name, email)
with input as (
  select :users::json('{
    "type": "array",
    "maxItems": 1000,
    "items": {
      "type": "object",
      "properties": {
        "name": { "type": "string" },
        "email": { "type": ["string", "null"], "format": "email" }
      },
      "required": ["name"]
    }
  }') as users
)
select u.name, u.email
from input, json_table(input.users, '$[*]' columns (
  name text path '$.name',
  email varchar(255) path '$.email'
)) as u
```

```ts
// Params
{ users: { name: string; email?: string | null }[] }
// Returns
void
```

SQLite:

```sql
with input as (
  select :users::json('{
    "type": "array",
    "maxItems": 1000,
    "items": {
      "type": "object",
      "properties": {
        "name": { "type": "string" },
        "email": { "type": ["string", "null"], "format": "email" }
      },
      "required": ["name"]
    }
  }') as users
)
insert into users (name, email)
select u.value ->> 'name', u.value ->> 'email'
from input, json_each(input.users) as u
returning id
```

```ts
// Params
{ users: { name: string; email?: string | null }[] }
// Returns
{ id: number }[]
```

## Nested inserts

Users with their posts, in one parameter.

**Postgres**

Postgres writes both tables in one statement:

Postgres:

```sql
with input as (
  select :users::jsonb('{
    "type": "array",
    "items": {
      "type": "object",
      "properties": {
        "name": { "type": "string" },
        "email": { "type": "string", "format": "email" },
        "posts": {
          "type": "array",
          "items": {
            "type": "object",
            "properties": { "title": { "type": "string" } },
            "required": ["title"]
          }
        }
      },
      "required": ["name", "email", "posts"]
    }
  }') as users
),
new_users as (
  insert into users (name, email)
  select u.name, u.email
  from input, jsonb_to_recordset(input.users) as u(name text, email text)
  returning id, email
)
insert into posts (user_id, title)
select n.id, p.title
from input
cross join jsonb_to_recordset(input.users) as u(email text, posts jsonb)
join new_users n on n.email = u.email
cross join jsonb_to_recordset(u.posts) as p(title text)
```

```ts
// Params
{
  users: {
    name: string;
    email: string;
    posts: { title: string }[];
  }[];
}
// Returns
void
```

**MySQL**

On MySQL, a `with` only reads. So the users and the posts are two statements in one transaction:

`main.ts`:

```ts
import mysql from "mysql2/promise";
import insertUsers, { type Params } from "./insert_users.sql";
//                         ^? type Params = {
//                                users: {
//                                    name: string;
//                                    email: string;
//                                }[];
//                            }
import insertPosts from "./insert_posts.sql";

const db = mysql.createPool(process.env.DATABASE_URL!);
const users = [
  {
    name: "Ada",
    email: "ada@example.com",
    posts: [{ title: "Notes" }],
  },
];

const conn = await db.getConnection();
try {
  await conn.beginTransaction();
  await insertUsers.run(conn, { users });
  await insertPosts.run(conn, { users });
  await conn.commit();
} catch (error) {
  await conn.rollback();
  throw error;
} finally {
  conn.release();
}
```

`insert_users.sql`:

```sql
insert into users (name, email)
with input as (
  select :users::json('{
    "type": "array",
    "items": {
      "type": "object",
      "properties": {
        "name": { "type": "string" },
        "email": { "type": "string", "format": "email" }
      },
      "required": ["name", "email"]
    }
  }') as users
)
select u.name, u.email
from input, json_table(input.users, '$[*]' columns (
  name text path '$.name',
  email varchar(255) path '$.email'
)) as u
```

`insert_posts.sql`:

```sql
insert into posts (user_id, title)
with input as (
  select :users::json('{
    "type": "array",
    "items": {
      "type": "object",
      "properties": {
        "email": { "type": "string" },
        "posts": {
          "type": "array",
          "items": {
            "type": "object",
            "properties": { "title": { "type": "string" } },
            "required": ["title"]
          }
        }
      },
      "required": ["email", "posts"]
    }
  }') as users
)
select users.id, u.title
from input, json_table(input.users, '$[*]' columns (
  email varchar(255) collate utf8mb4_0900_ai_ci path '$.email',
  nested path '$.posts[*]' columns (title text path '$.title')
)) as u
join users on users.email = u.email
where u.title is not null
```

**SQLite**

On SQLite, a `with` only reads. So the users and the posts are two statements in one transaction:

`main.ts`:

```ts
import Database from "better-sqlite3";
import insertUsers, { type Params } from "./insert_users.sql";
//                         ^? type Params = {
//                                users: {
//                                    name: string;
//                                    email: string;
//                                }[];
//                            }
import insertPosts from "./insert_posts.sql";

const db = new Database("app.db");
const users = [
  {
    name: "Ada",
    email: "ada@example.com",
    posts: [{ title: "Notes" }],
  },
];

db.transaction(() => {
  insertUsers.runSync(db, { users });
  insertPosts.runSync(db, { users });
})();
```

`insert_users.sql`:

```sql
with input as (
  select :users::json('{
    "type": "array",
    "items": {
      "type": "object",
      "properties": {
        "name": { "type": "string" },
        "email": { "type": "string", "format": "email" }
      },
      "required": ["name", "email"]
    }
  }') as users
)
insert into users (name, email)
select u.value ->> 'name', u.value ->> 'email'
from input, json_each(input.users) as u
```

`insert_posts.sql`:

```sql
with input as (
  select :users::json('{
    "type": "array",
    "items": {
      "type": "object",
      "properties": {
        "email": { "type": "string" },
        "posts": {
          "type": "array",
          "items": {
            "type": "object",
            "properties": { "title": { "type": "string" } },
            "required": ["title"]
          }
        }
      },
      "required": ["email", "posts"]
    }
  }') as users
)
insert into posts (user_id, title)
select users.id, p.value ->> 'title'
from input
join json_each(input.users) as u
join users on users.email = u.value ->> 'email'
join json_each(u.value -> 'posts') as p
```

**SQL Server**

On SQL Server, a `with` only reads, so the users and the posts are two statements, run in one transaction:

`main.ts`:

```ts
import sql from "mssql";
import insertUsers, { type Params } from "./insert_users.sql";
//                         ^? type Params = {
//                                users: {
//                                    name: string;
//                                    email: string;
//                                }[];
//                            }
import insertPosts from "./insert_posts.sql";

const users = [
  {
    name: "Ada",
    email: "ada@example.com",
    posts: [{ title: "Notes" }],
  },
];

const tx = new sql.Transaction(db);
await tx.begin();
try {
  await insertUsers.run(tx, { users });
  await insertPosts.run(tx, { users });
  await tx.commit();
} catch (error) {
  await tx.rollback();
  throw error;
}
```

`insert_users.sql`:

```sql
with input as (
  select @users::json('{
    "type": "array",
    "items": {
      "type": "object",
      "properties": {
        "name": { "type": "string" },
        "email": { "type": "string", "format": "email" }
      },
      "required": ["name", "email"]
    }
  }') as users
)
insert into users (name, email)
select u.name, u.email
from input cross apply openjson(input.users) with (
  name nvarchar(100) '$.name',
  email nvarchar(255) '$.email'
) as u
```

`insert_posts.sql`:

```sql
with input as (
  select @users::json('{
    "type": "array",
    "items": {
      "type": "object",
      "properties": {
        "email": { "type": "string" },
        "posts": {
          "type": "array",
          "items": {
            "type": "object",
            "properties": { "title": { "type": "string" } },
            "required": ["title"]
          }
        }
      },
      "required": ["email", "posts"]
    }
  }') as users
)
insert into posts (user_id, title)
select owner.id, p.title
from input
cross apply openjson(input.users) with (
  email nvarchar(255) '$.email',
  posts nvarchar(max) '$.posts' as json
) as u
cross apply openjson(u.posts) with (title nvarchar(200) '$.title') as p
join users as owner on owner.email = u.email
```

## Discriminated unions

A `oneOf` in a schema is a [union](https://reylo.dev/docs/inference#unions). Give each member a key with one value, and it is a discriminated union, which TypeScript narrows on that key:

```sql
-- Schema (Postgres)
create extension if not exists pg_jsonschema;

create table events (
  id serial primary key,
  payload jsonb not null check (jsonb_matches_schema('{
    "type": "object",
    "oneOf": [{
      "properties": {
        "kind": { "const": "click" },
        "x": { "type": "integer" },
        "y": { "type": "integer" }
      },
      "required": ["kind", "x", "y"],
      "additionalProperties": false
    }, {
      "properties": {
        "kind": { "const": "key" },
        "code": { "type": "string" }
      },
      "required": ["kind", "code"],
      "additionalProperties": false
    }]
  }', payload))
);
```

```sql
-- Schema (MySQL)
-- MySQL checks JSON Schema draft 4, which has no const
create table events (
  id int auto_increment primary key,
  payload json not null check (json_schema_valid('{
    "type": "object",
    "oneOf": [{
      "properties": {
        "kind": { "enum": ["click"] },
        "x": { "type": "integer" },
        "y": { "type": "integer" }
      },
      "required": ["kind", "x", "y"],
      "additionalProperties": false
    }, {
      "properties": {
        "kind": { "enum": ["key"] },
        "code": { "type": "string" }
      },
      "required": ["kind", "code"],
      "additionalProperties": false
    }]
  }', payload))
);
```

Postgres and MySQL:

```sql
-- hover events: payload's type comes from its JSON Schema
select id, payload
from events
where id = :id::int
```

```ts
// Params
{ id: number }
// Returns
{
  id: number;
  payload:
    | { kind: "click"; x: number; y: number }
    | { kind: "key"; code: string };
} | null
```

A parameter's schema works the same way:

Postgres:

```sql
with input as (
  select :events::jsonb('{
    "type": "array",
    "items": {
      "oneOf": [
        {
          "type": "object",
          "properties": {
            "kind": { "type": "string", "const": "click" },
            "x": { "type": "integer" },
            "y": { "type": "integer" }
          },
          "required": ["kind", "x", "y"]
        },
        {
          "type": "object",
          "properties": {
            "kind": { "type": "string", "const": "key" },
            "code": { "type": "string" }
          },
          "required": ["kind", "code"]
        }
      ]
    }
  }') as events
)
insert into events (kind, payload)
select e.value ->> 'kind', e.value
from input, jsonb_array_elements(input.events) as e(value)
```

```ts
// Params
{
  events: (
    | {
        kind: "click";
        x: number | bigint;
        y: number | bigint;
        [key: string]: unknown;
      }
    | {
        kind: "key";
        code: string;
        [key: string]: Json | undefined;
      }
  )[];
}
// Returns
void
```

MySQL:

```sql
insert into events (kind, payload)
with input as (
  select :events::json('{
    "type": "array",
    "items": {
      "oneOf": [
        {
          "type": "object",
          "properties": {
            "kind": { "type": "string", "const": "click" },
            "x": { "type": "integer" },
            "y": { "type": "integer" }
          },
          "required": ["kind", "x", "y"]
        },
        {
          "type": "object",
          "properties": {
            "kind": { "type": "string", "const": "key" },
            "code": { "type": "string" }
          },
          "required": ["kind", "code"]
        }
      ]
    }
  }') as events
)
select e.kind, e.payload
from input, json_table(input.events, '$[*]' columns (
  kind text path '$.kind',
  payload json path '$'
)) as e
```

```ts
// Params
{
  events: (
    | {
        kind: "click";
        x: number | bigint;
        y: number | bigint;
        [key: string]: unknown;
      }
    | {
        kind: "key";
        code: string;
        [key: string]: Json | undefined;
      }
  )[];
}
// Returns
void
```

SQLite:

```sql
with input as (
  select :events::json('{
    "type": "array",
    "items": {
      "oneOf": [
        {
          "type": "object",
          "properties": {
            "kind": { "type": "string", "const": "click" },
            "x": { "type": "integer" },
            "y": { "type": "integer" }
          },
          "required": ["kind", "x", "y"]
        },
        {
          "type": "object",
          "properties": {
            "kind": { "type": "string", "const": "key" },
            "code": { "type": "string" }
          },
          "required": ["kind", "code"]
        }
      ]
    }
  }') as events
)
insert into events (kind, payload)
select e.value ->> 'kind', e.value
from input, json_each(input.events) as e
```

```ts
// Params
{
  events: (
    | {
        kind: "click";
        x: number | bigint;
        y: number | bigint;
        [key: string]: unknown;
      }
    | {
        kind: "key";
        code: string;
        [key: string]: Json | undefined;
      }
  )[];
}
// Returns
void
```
