# Inference

> Live SQL type inference for nullability, cardinality, and JSON shapes, plus named, nullable, cast, JSON Schema, and structured parameters.

Reylo infers types, nullability, and cardinality directly from your live database. Pick an example below, or read on for parameter syntax:

- **Nullability & joins:** Tracks `NOT NULL` columns, nullable `LEFT JOIN` outputs, `WHERE` narrowing (`IS NOT NULL`), and expression nullability.
- **Cardinality:** Infers single rows (`Row`), optional rows (`Row | null`), or arrays (`Row[]`) from primary keys, unique constraints, aggregates, `LIMIT 1`, and `RETURNING` / upserts.
- **Aggregates, windows & subqueries:** Types `GROUP BY` / `ROLLUP` nullability, window functions (`row_number`, `lag`), CTEs, lateral joins, and scalar subqueries.
- **Enums & literal unions:** Infers database enums, `CHECK (col IN (…))` constraints, and `CASE` literal unions.
- **JSON & JSON Schema:** Structurally types `json_agg` / `json_build_object` trees, nested fetching, JSON Schema `CHECK` columns, and validated JSON parameters (including discriminated `oneOf` unions).
- **Lists & bulk operations:** Types list filters (`ANY(:ids)`, `json_table`, `json_each`), bulk inserts, and nested multi-table inserts.

## Named parameters

Write parameters as `:name`, or `@name` on SQL Server. Pass them to `.run()` as an object. If the query doesn't determine a parameter's type, add a [cast](https://reylo.dev/docs/typescript/inference#casts) such as `:q::text`:

`main.ts`:

```ts
import searchUsers from "./inferred_search_users.sql";

const users = await sql.run(searchUsers, { q: "ada" });
```

`inferred_search_users.sql`:

```sql
select id, name
from users
where name like concat('%', :q::text, '%')
```

## Nullable and optional parameters

Parameters are required and non-null by default. To accept `null` or make a parameter optional, cast it to `nullable(…)` in your SQL:

`main.ts`:

```ts
import postsByUser from "./inferred_posts_by_user.sql";

// user_id is inferred as optional: { user_id?: number | null }
await sql.run(postsByUser, { user_id: 1 });
await sql.run(postsByUser, { user_id: null });
await sql.run(postsByUser, {}); // omitting a nullable parameter passes NULL
```

`inferred_posts_by_user.sql`:

```sql
select id, title
from posts
where user_id = coalesce(:user_id::nullable(int), user_id)
```

A parameter written directly into a nullable column without a cast is also nullable and optional:

`main.ts`:

```ts
import createUser from "./create_user.sql";

// email is nullable in the schema, so it can be omitted or set to null
await sql.run(createUser, { name: "Ada" });
await sql.run(createUser, { name: "Grace", email: null });
```

`create_user.sql`:

```sql
insert into users (name, email) values (:name, :email)
```

Writing `coalesce(:x, col)` or `:x is null` isn't enough to make `:x` nullable. Add `::nullable(…)`. For any other parameter, passing `null` or leaving it out is a type error, and throws in `.run()`.

## Casts

Cast a parameter when the query doesn't determine its type. Reylo compiles the cast to your database's own syntax:

Postgres:

```sql
select id, name
from users
where name like concat('%', :q::text, '%')
```

```ts
// Params
{ q: string }
// Returns
{ id: Id<number, "public.users.id">; name: string }[]
```

MySQL:

```sql
select id, name
from users
where name like concat('%', :q::text, '%')
```

```ts
// Params
{ q: string }
// Returns
{ id: Id<number, "users.id">; name: string }[]
```

SQLite:

```sql
select id, name
from users
where name like concat('%', :q::text, '%')
```

```ts
// Params
{ q: string }
// Returns
{ id: Id<number, "main.users.id">; name: string }[]
```

SQL Server:

```sql
select id, name
from users
where name like concat('%', @q::text, '%')
```

```ts
// Params
{ q: string }
// Returns
{ id: Id<number, "dbo.users.id">; name: string }[]
```

If nothing determines a parameter's type:

**When a parameter's type cannot be inferred**

You'll get an error telling you to [cast it](https://reylo.dev/docs/typescript/inference#casts). To type it as `unknown` instead, set [`allow_untyped_params: true`](https://reylo.dev/docs/configuration#allow_untyped_params).

**Postgres**

Postgres types a parameter from its context. A bare `select :x` is a `string`, and `select :x is null` needs a cast.

**MySQL**

A bare `select :x` is a `string`. Beside a bare `NULL`, like `greatest(null, :x)` or `coalesce(:x, null, 1)`, MySQL types `:x` as a binary string. Inside an aggregate, a `case` without `else` like `min(case when id = 1 then :x end)` types the column as binary too. So the same query returns bytes on one driver and text on another.

Reylo reports an error in both cases, even with `allow_untyped_params: true`. Reylo's `:x::text` compiles to a bare placeholder, so use MySQL's own `cast()`:

```sql
select greatest(null, cast(:x as char))
```

Use `cast(:x as binary)` or `:x::binary` when the parameter should be bytes.

**SQLite**

A bare `select :x` has no type until you cast it. Neither does an argument of a table-valued function, except `json_each` and `json_tree`:

```sql
select length(:text::text) as n
```

Functions your application registers fail the type check. Reylo prepares the statement in its own SQLite, which doesn't have them. Apply them in TypeScript instead.

**ClickHouse**

ClickHouse doesn't infer parameter types. Declare each one as `{x:String}` or `:x::String`. A bare `:x` is an error.

**SQL Server**

SQL Server types a parameter from its context. A bare `select @x` is an error until you cast it:

```sql
select len(@text::text) as n
```

## Repeated parameters

You can use a parameter more than once. Reylo infers the narrowest type among its uses, one that every other use accepts:

```sql
-- email is nullable, so the comparison narrows :email to string (not null)
update users set email = :email where id = :id and email <> :email
```

How different uses combine:

- **Nulls.** The parameter accepts `null` only when every use does.
- **Scalar parameters.** Within the same kind, the tighter limit wins. For example, `varchar(20)` wins over `text`, and `int` over `bigint`.
- **JSON parameters.** One written to several columns takes what all of their JSON Schemas admit.
- **Structured parameters.** For `::row` and `::rows`, give each member the same limits and JSON Schema at every use.
- **Conflicts.** Different kinds, different casts, or incompatible limits are an error. The message names the fix.
- **Null checks.** On Postgres, a test like `:min is null` still needs a cast at each use.

## JSON parameters

Put a JSON Schema inside a `::json('{…}')` or `::jsonb('{…}')` cast. Reylo uses it to infer the parameter's type, and validates your input when you call `.run()`:

`main.ts`:

```ts
import recordClick from "./record_click.sql";

await sql.run(recordClick, { payload: { x: 10, y: 20, button: "left" } });

// type-checks, but .run() rejects it: x must be an integer
await sql.run(recordClick, { payload: { x: 1.5, y: 20 } });
```

`record_click.sql`:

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

A schema `"integer"` also accepts a `bigint`, keeping 64-bit integers exact past 2^53:

```ts
import recordClick from "./record_click.sql";

await sql.run(recordClick, { payload: { x: 9007199254740993n, y: 20 } });

// .run() rejects a number past 2^53, which JavaScript has already rounded
await sql.run(recordClick, { payload: { x: 9007199254740993, y: 20 } });
```

A few rules:

- **SQL `NULL` vs JSON `null`:** For a non-nullable parameter, `null` is passed as JSON `null`, if the schema allows `"null"`. To make it optional and pass SQL `NULL`, wrap the cast in `nullable(…)`, as in `:meta::nullable(jsonb('{…}'))`.
- **Inferred column schemas:** On [Postgres](https://reylo.dev/docs/postgres#json) and [MySQL](https://reylo.dev/docs/mysql#json), a parameter written to a column with a JSON Schema `CHECK` constraint takes its type from that schema. So does a member of `::row(…)` or `::rows(…)` inserted into one. No cast needed.
- **More schema forms:** See [nested objects and formats](https://reylo.dev/docs/typescript/inference?example=typed-json), [`oneOf` unions](https://reylo.dev/docs/typescript/inference?example=oneof), and [bulk inserts](https://reylo.dev/docs/typescript/inference#bulk-inserts).

Syntax and compiled SQL vary by database:

| Database | Syntax | Compiled SQL |
| --- | --- | --- |
| Postgres | `:p::json('{…}')`, `:p::jsonb('{…}')` | `$1::json`, `$1::jsonb` |
| MySQL | `:p::json('{…}')` | `cast(? as json)` |
| SQLite | `:p::json('{…}')` | `?` |
| SQL Server | `@p::json('{…}')` | `CAST(@p_1 AS nvarchar(max))` |
| ClickHouse | Not supported | Use typed parameters like `{p:String}` |

## Bulk inserts

To insert many rows, pass an array of objects as one [JSON parameter](https://reylo.dev/docs/typescript/inference#json-parameters):

```ts
import createUsers from "./create_users.sql";

await sql.run(createUsers, {
  users: [
    { name: "Ada", email: "ada@example.com" },
    { name: "Grace", email: null },
  ],
});
```

In the query, unpack the array into rows:

Postgres:

```sql
with input as (
  select :users::jsonb('{
    "type": "array",
    "items": {
      "type": "object",
      "properties": {
        "name": { "type": "string" },
        "email": { "type": ["string", "null"] }
      },
      "required": ["name", "email"]
    }
  }') as users
)
insert into users (name, email)
select u.name, u.email
from input, jsonb_to_recordset(input.users) as u(name text, email text)
```

```ts
// Params
{ users: { name: string; email: string | null }[] }
// Returns
void
```

MySQL:

```sql
insert into users (name, email)
with input as (
  select :users::json('{
    "type": "array",
    "items": {
      "type": "object",
      "properties": {
        "name": { "type": "string" },
        "email": { "type": ["string", "null"] }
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

```ts
// Params
{ users: { name: string; email: string | null }[] }
// Returns
void
```

SQLite:

```sql
with input as (
  select :users::json('{
    "type": "array",
    "items": {
      "type": "object",
      "properties": {
        "name": { "type": "string" },
        "email": { "type": ["string", "null"] }
      },
      "required": ["name", "email"]
    }
  }') as users
)
insert into users (name, email)
select u.value ->> 'name', u.value ->> 'email'
from input, json_each(input.users) as u
```

```ts
// Params
{ users: { name: string; email: string | null }[] }
// Returns
void
```

SQL Server:

```sql
with input as (
  select @users::json('{
    "type": "array",
    "items": {
      "type": "object",
      "properties": {
        "name": { "type": "string" },
        "email": { "type": ["string", "null"] }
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

```ts
// Params
{ users: { name: string; email: string | null }[] }
// Returns
void
```

As shorthand, cast the parameter to `::rows(…)`. The call stays the same:

Postgres and SQLite:

```sql
insert into users :users::rows(name text not null, email text)
```

```ts
// Params
{ users: readonly { name: string; email?: string | null }[] }
// Returns
void
```

MySQL:

```sql
insert into users :users::rows(name text not null, email varchar(255))
```

```ts
// Params
{ users: readonly { name: string; email?: string | null }[] }
// Returns
void
```

## Structured parameters

Cast a parameter to `::rows(…)` for an array of objects, or `::row(…)` for one object. Mark a member with `?`, and a row that leaves it out takes the column's default:

`main.ts`:

```ts
import addUsers from "./add_users.sql";

await sql.run(addUsers, {
  users: [{ name: "Ada" }, { name: "Grace" }], // role takes its default
});
```

**add_users.sql (Postgres)**:

```sql
insert into users :users::rows(name text not null, role? user_role not null)
```

**add_users.sql (MySQL)**:

```sql
insert into users :users::rows(name text not null, role? enum('admin', 'member') not null)
```

**add_users.sql (SQLite)**:

```sql
insert into users :users::rows(name text not null, role? text not null)
```

Write each member as `name[?] type [not null]`. The type can be a [JSON Schema cast](https://reylo.dev/docs/typescript/inference#json-parameters) like `jsonb('…')`:

| Column syntax | TypeScript type | Behavior |
| --- | --- | --- |
| `name text not null` | `string` | Required and non-null |
| `email text` | `string \| null` (optional) | Omitting uses the column default on insert (or `NULL`); passing `null` stores `NULL` |
| `role? user_role not null` | `"admin" \| "member"` (optional) | Omitting uses the column default; explicit `null` is rejected |

In an insert, every member is checked against the table. Type mismatches, generated columns, and missing required columns are errors. A `?` needs a column default. For a single object, cast to `::row(…)`:

`main.ts`:

```ts
import registerUser from "./register_user.sql";

const created = await sql.run(registerUser, {
  user: { name: "Ada", email: "ada@example.com" },
});
```

`register_user.sql`:

```sql
insert into users :user::row(name text not null, email text, role? user_role not null)
returning id, name, email, role
```

Use them anywhere a table goes, such as `from` or `join`. Refer to them by alias or parameter name. A `?` is only allowed in inserts:

`main.ts`:

```ts
import updateUserEmails from "./update_user_emails.sql";

const updated = await sql.run(updateUserEmails, {
  updates: [
    { id: 1, email: "ada@example.com" },
    { id: 2, email: null },
  ],
});
```

`update_user_emails.sql`:

```sql
update users u
set email = v.email
from :updates::rows(id int not null, email text) as v
where u.id = v.id
returning u.id, u.email
```

Support and per-row defaults vary by database:

| Database | Support |
| --- | --- |
| Postgres, SQLite | Supported. Rows can omit different keys. One static statement applies the database defaults, checked for freshness |
| MySQL | Supported. Every row in one insert batch must pass the same keys, or `.run()` throws a `TypeError` |
| SQL Server, ClickHouse | Not supported (a type error). On SQL Server, use a [JSON parameter](https://reylo.dev/docs/typescript/inference#bulk-inserts) |
