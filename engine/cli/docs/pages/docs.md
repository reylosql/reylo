# Reylo

> Reylo is an engine that infers type information from SQL queries, read from your live database. TypeScript and Rust use its types as you write, and its CLI writes and runs your migrations.

An engine that infers the types of your SQL queries

Reylo is a direct alternative to ORMs and query builders. Instead of re-declaring your schema in application code, you write plain SQL and let your database infer every type.

**Postgres**:

```sql
create extension if not exists pg_jsonschema;

create type user_role as enum ('admin', 'member');

create table users (
  id serial primary key,                     -- at most one row per id
  name text not null,                        -- name: string
  email text unique,                         -- email: string | null
  role user_role not null default 'member',  -- role: "admin" | "member"
  tags text[] not null default '{}',         -- tags: (string | null)[]
  created_at timestamptz                     -- created_at: string
    not null default now()
);

create table posts (
  id serial primary key,
  user_id integer not null references users (id),
  title text not null,
  body text,
  published_at timestamptz
);

create table events (
  id serial primary key,
  kind text not null
    check (kind in ('click', 'key')),        -- kind: "click" | "key"
  payload jsonb not null                     -- payload: what the schema admits
    check (jsonb_matches_schema('{
      "type": "object",
      "properties": {
        "x": { "type": "integer" },
        "y": { "type": "integer" },
        "code": { "type": "string" }
      }
    }', payload))
);
```

**MySQL**:

```sql
create table users (
  id int auto_increment primary key,          -- at most one row per id
  name text not null,                         -- name: string
  email varchar(255) unique,                  -- email: string | null
  role enum('admin', 'member')                -- role: "admin" | "member"
    not null default 'member',
  tags json not null default (json_array()),  -- tags: Json
  created_at datetime                         -- created_at: string, UTC
    not null default (utc_timestamp())
);

create table posts (
  id int auto_increment primary key,
  user_id int not null,
  title text not null,
  body text,
  published_at datetime,
  foreign key (user_id) references users (id)
);

create table events (
  id int auto_increment primary key,
  kind text not null,
  payload json not null                       -- payload: what the schema admits
    check (json_schema_valid('{
      "type": "object",
      "properties": {
        "x": { "type": "integer" },
        "y": { "type": "integer" },
        "code": { "type": "string" }
      }
    }', payload))
);
```

**SQLite**:

```sql
create table users (
  id integer primary key,               -- at most one row per id
  name text not null,                   -- name: string
  email text unique,                    -- email: string | null
  role text not null default 'member'   -- role: string
    check (role in ('admin', 'member')),
  tags text not null default '[]',      -- tags: string, JSON text
  created_at text                       -- created_at: string, UTC
    not null default (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
) strict;

create table posts (
  id integer primary key,
  user_id integer not null references users (id),
  title text not null,
  body text,
  published_at text
) strict;

create table events (
  id integer primary key,
  kind text not null,
  payload text not null
) strict;
```

**ClickHouse**:

```sql
CREATE TABLE users (
  id UInt32,                             -- no unique key: say LIMIT 1
  name String,                           -- name: string
  email Nullable(String),                -- email: string | null
  role Enum8('admin' = 1, 'member' = 2)  -- role: "admin" | "member"
    DEFAULT 'member',
  tags Array(String),                    -- tags: string[]
  created_at DateTime64(3, 'UTC')        -- created_at: string
    DEFAULT now64(3)
) ENGINE = MergeTree ORDER BY id;

CREATE TABLE posts (
  id UInt32,
  user_id UInt32,
  title String,
  body Nullable(String),
  published_at Nullable(DateTime64(3, 'UTC'))
) ENGINE = MergeTree ORDER BY id;

CREATE TABLE events (
  id UInt32,
  kind Enum8('click' = 1, 'key' = 2),    -- kind: "click" | "key"
  payload String                         -- payload: string, JSON text
) ENGINE = MergeTree ORDER BY id;
```

**SQL Server**:

```sql
create table users (
  id int identity(1, 1) primary key,          -- at most one row per id
  name nvarchar(100) not null,                -- name: string
  email nvarchar(255) unique,                 -- email: string | null
  role varchar(10) not null default 'member'  -- role: string
    check (role in ('admin', 'member')),
  tags nvarchar(max) not null default '[]'    -- tags: string, JSON text
    check (isjson(tags) = 1),
  created_at datetimeoffset(3)                -- created_at: string
    not null default sysdatetimeoffset()
);

create table posts (
  id int identity(1, 1) primary key,
  user_id int not null references users (id),
  title nvarchar(200) not null,
  body nvarchar(max),
  published_at datetimeoffset(3)
);

create table events (
  id int identity(1, 1) primary key,
  kind varchar(10) not null
    check (kind in ('click', 'key')),
  payload nvarchar(max) not null
    check (isjson(payload) = 1)
);
```

```sql
SELECT id, name, email FROM users WHERE id = {id:UInt32} LIMIT 1
```

```sql
select id, name, email from users where id = :id::int
```

```sql
select id, name, email from users where id = @id
```

If you have a query like this:

`get_author.sql`:

```sql
-- hover a table to see its declaration
select u.id, u.name, count(p.id)::int as post_count
from users u
left join posts p on p.user_id = u.id
where u.id = :id::int
group by u.id
```

**TypeScript**

You can use it like this. Hover over `author` to see the inferred type!

**Rust**

You can use it like this:

**TypeScript**:

```ts
import postgres from "postgres";
import { reylo } from "reylo/adapters/postgres";
import getAuthor from "./get_author.sql";

const db = reylo(postgres(process.env.DATABASE_URL!));
const author = await db.run(getAuthor, { id: 1 });
```

**Rust**:

```rust
#[reylo::sqlx::sql("
    select u.id, u.name, count(p.id)::int as post_count
    from users u
    left join posts p on p.user_id = u.id
    where u.id = :id::int
    group by u.id
")]
pub mod get_author {}

let author = get_author::Query { id: 1 }.run(&pool).await?.expect("author 1");
author.
```

**TypeScript**

> **Content mappers.** Reylo relies on the Content Mapper API (introduced in TypeScript 7.1) to let you directly import `.sql` files into TypeScript.

With no duplicate schema and no query-builder API to learn, your database stays the source of truth. Reylo is the perfect option for the agent era:

- 💪 **The full power of SQL** — any syntax, function or operator your database supports
- 🌵 **DRY** — no redundant hand-written types
- 🎯 **Checked against your database** — a misspelled column is a compile error
- 🤖 **Agent-friendly** — DRY code is more maintainable for agents
- 🧩 **Postgres, MySQL, SQLite, ClickHouse (preview), and SQL Server (preview)** — Neon, PlanetScale, Cloudflare D1, Turso, and more
- 🔌 **Your own driver** — `pg`, postgres.js, `mysql2`, `better-sqlite3`, `@clickhouse/client`, `mssql`, and [more](https://reylo.dev/docs/typescript/api#drivers) in TypeScript; sqlx in Rust for Postgres, MySQL, and SQLite

Need schema migrations too? [Reylo Migrate](https://reylo.dev/docs/migrate) models your schema in `schema.sql`.

## Inference

Reylo infers types, nullability, and cardinality directly from your SQL. Pick an example below to inspect its inferred types across dialects:

- **Nullability & joins:** Tracks `NOT NULL` columns, nullable `LEFT JOIN` outputs, `WHERE` narrowing (`IS NOT NULL`), and expression nullability.
- **Cardinality:** Infers single rows (`Row`), optional rows (`Row | null`), or arrays (`Row[]`) from primary keys, unique constraints, aggregates, `LIMIT 1`, and `RETURNING` / upserts.
- **Aggregates, windows & subqueries:** Types `GROUP BY` / `ROLLUP` nullability, window functions (`row_number`, `lag`), CTEs, lateral joins, and scalar subqueries.
- **Enums & literal unions:** Infers database enums, `CHECK (col IN (…))` constraints, and `CASE` literal unions.
- **JSON & JSON Schema:** Structurally types `json_agg` / `json_build_object` trees, nested fetching, JSON Schema `CHECK` columns, and validated JSON parameters (including discriminated `oneOf` unions).
- **Lists & bulk operations:** Types list filters (`ANY(:ids)`, `json_table`, `json_each`), bulk inserts, and nested multi-table inserts.

See [Primitives](https://reylo.dev/docs/typescript/primitives) for the full type table and [parameter casts](https://reylo.dev/docs/typescript/inference#casts).

## How it works

Reylo prepares each query against your *live dev database* without running it and reads back the server's type metadata. On SQLite, it prepares the statement against your schema in its own copy of SQLite.
