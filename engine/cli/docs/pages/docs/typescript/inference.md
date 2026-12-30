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

Write parameters as `:name` (or `@name` on SQL Server) and pass an object with those keys to `.run()`. Where the query doesn't pin down a type, add a [cast](https://reylo.dev/docs/typescript/inference#casts) such as `:q::text`:

`main.ts`:

```ts
import searchUsers from "./inferred_search_users.sql";

const users = await searchUsers.run(db, { q: "ada" });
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
await postsByUser.run(db, { user_id: 1 });
await postsByUser.run(db, { user_id: null });
await postsByUser.run(db, {}); // omitting a nullable parameter passes NULL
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
await createUser.run(db, { name: "Ada" });
await createUser.run(db, { name: "Grace", email: null });
```

`create_user.sql`:

```sql
insert into users (name, email) values (:name, :email)
```

Writing `coalesce(:x, col)` or `:x is null` does not make `:x` nullable on its own; add `::nullable(…)` to accept `null`. Any other parameter rejects `null` or omission at compile time and throws in `.run()`.

## Casts

Where a query doesn't pin down a parameter's type, cast it. Reylo compiles the cast to each database's own syntax:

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

MySQL and SQLite:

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
{ id: number; name: string }[]
```

Where nothing gives a parameter a type:

**When a parameter's type cannot be inferred**

It's an error that says to [cast it](https://reylo.dev/docs/typescript/inference#casts), unless [`allow_untyped_params: true`](https://reylo.dev/docs/configuration#allow_untyped_params) types it `unknown`.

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

## Repeated parameters

You can reuse a parameter name in the same statement. Reylo takes the narrowest type among its uses, one whose values every other use accepts:

```sql
-- email is nullable, so the comparison narrows :email to string (not null)
update users set email = :email where id = :id and email <> :email
```

A repeated parameter accepts `null` only when every use accepts `null`. Tighter limits win within the same kind, such as `varchar(20)` beside `text` or `int` beside `bigint`. Uses of different kinds, differing casts, or incompatible limits error and name the fix. On Postgres, a test like `:min is null` still needs a cast at each use.

## JSON parameters

Pass a JSON Schema string inside a `::json('{…}')` or `::jsonb('{…}')` cast. Reylo infers the TypeScript type and validates values when `.run()` executes:

`main.ts`:

```ts
import recordClick from "./record_click.sql";

await recordClick.run(db, { payload: { x: 10, y: 20, button: "left" } });

// type-checks, but .run() rejects it: x must be an integer
await recordClick.run(db, { payload: { x: 1.5, y: 20 } });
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

await recordClick.run(db, { payload: { x: 9007199254740993n, y: 20 } });

// .run() rejects a number past 2^53, which JavaScript has already rounded
await recordClick.run(db, { payload: { x: 9007199254740993, y: 20 } });
```

A few rules apply across queries:

- **SQL `NULL` vs JSON `null`:** A non-nullable JSON parameter passes `null` as JSON `null` when its schema allows `"null"`. Wrap the cast in `nullable(…)` (such as `:meta::nullable(jsonb('{…}'))`) to make it optional and pass SQL `NULL`.
- **Inferred column schemas on Postgres:** Writing into a column with a [JSON Schema `CHECK` constraint](https://reylo.dev/docs/postgres#json) infers the parameter schema with no cast.
- **More schema forms:** Explore [nested objects and formats](https://reylo.dev/docs/typescript/inference?example=typed-json), [`oneOf` unions](https://reylo.dev/docs/typescript/inference?example=oneof), and [bulk inserts](https://reylo.dev/docs/typescript/inference#bulk-inserts).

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

await createUsers.run(db, {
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

await addUsers.run(db, {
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

Each member writes `name[?] type [not null]`, and can carry a [JSON Schema cast](https://reylo.dev/docs/typescript/inference#json-parameters) like `jsonb('…')`:

| Column syntax | TypeScript type | Behavior |
| --- | --- | --- |
| `name text not null` | `string` | Required and non-null |
| `email text` | `string \| null` (optional) | Omitting uses the column default on insert (or `NULL`); passing `null` stores `NULL` |
| `role? user_role not null` | `"admin" \| "member"` (optional) | Omitting uses the column default; explicit `null` is rejected |

In an insert, Reylo checks every member against the target table. Type mismatches, generated columns, and missing required columns fail the check. Adding `?` requires a column default. For a single object, cast to `::row(…)` instead:

`main.ts`:

```ts
import registerUser from "./register_user.sql";

const created = await registerUser.run(db, {
  user: { name: "Ada", email: "ada@example.com" },
});
```

`register_user.sql`:

```sql
insert into users :user::row(name text not null, email text, role? user_role not null)
returning id, name, email, role
```

Structured parameters also work anywhere a table goes, such as `from` or `join`. Reference them by an alias or parameter name; `?` is allowed only in inserts:

`main.ts`:

```ts
import updateUserEmails from "./update_user_emails.sql";

const updated = await updateUserEmails.run(db, {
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
| Postgres, SQLite | Supported; one static statement handles rows omitting different keys, applying database defaults checked for freshness |
| MySQL | Supported; every row in one insert batch must pass the same keys, or `.run()` throws `ParameterError` |
| SQL Server, ClickHouse | Refused at type check; use a [JSON parameter](https://reylo.dev/docs/typescript/inference#bulk-inserts) on SQL Server instead |
