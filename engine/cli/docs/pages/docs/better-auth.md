# Better Auth

> Use Reylo with Better Auth. Share one database connection, keep the auth tables in schema.sql, and write typed queries that join users to your own tables.

Reylo runs on the same database connection as [Better Auth](https://www.better-auth.com), with no adapter in between.

```sql
create table "user" (
  id text primary key,
  name text not null,
  email text not null unique,
  "emailVerified" boolean not null,
  image text,
  "createdAt" timestamptz default current_timestamp not null,
  "updatedAt" timestamptz default current_timestamp not null
);

create table organization (
  id text primary key,
  name text not null,
  slug text not null unique,
  logo text,
  "createdAt" timestamptz not null,
  metadata text
);

create table member (
  id text primary key,
  "organizationId" text not null references organization (id) on delete cascade,
  "userId" text not null references "user" (id) on delete cascade,
  role text not null,
  "createdAt" timestamptz not null
);

create table invitation (
  id text primary key,
  "organizationId" text not null references organization (id) on delete cascade,
  email text not null,
  role text,
  status text not null,
  "expiresAt" timestamptz not null,
  "createdAt" timestamptz default current_timestamp not null,
  "inviterId" text not null references "user" (id) on delete cascade
);

create table projects (
  id uuid primary key default gen_random_uuid(),
  "ownerId" text not null references "user" (id) on delete cascade,
  name text not null
);
```

## Setup

Export your connection pool:

`db.ts`:

```ts
import pg from "pg";
import { reylo } from "reylo/adapters/pg";

export const pool = new pg.Pool({ connectionString: process.env.DATABASE_URL! });
export const db = reylo(pool);
```

Pass the same pool to Better Auth:

`auth.ts`:

```ts
import { betterAuth } from "better-auth";
import { pool } from "./db.ts";

export const auth = betterAuth({
  database: pool,
  emailAndPassword: { enabled: true },
});
```

A `mysql2` pool, `better-sqlite3`, and `node:sqlite` work the same way.

## Schema `schema.sql`

Better Auth writes the tables it needs as SQL. Add them to your [`schema.sql`](https://reylo.dev/docs/migrate):

```sh
npx auth@latest generate --output auth.sql
cat auth.sql >> reylo/schema.sql && rm auth.sql
```

Then write the migration and run it:

```sh
reylo migrate new add_auth
reylo migrate dev
```

Use `reylo migrate` in place of `npx auth migrate`, which changes the database without a migration file.

## Queries

Join Better Auth's tables to your own, and pass in the signed-in user's ID:

`account.ts`:

```ts
import { auth } from "./auth.ts";
import { db } from "./db.ts";
import getAccount from "./get_account.sql";

const session = await auth.api.getSession({ headers });
if (!session) throw new Error("Not signed in");

const account = await db.run(getAccount, { id: session.user.id });
//    ^? const account: {
//           name: string;
//           email: string;
//           projects: {
//               id: string;
//               name: string;
//           }[];
//       } | null
```

`get_account.sql`:

```sql
select
  u.name,
  u.email,
  (
    select coalesce(jsonb_agg(jsonb_build_object(
      'id', p.id,
      'name', p.name
    ) order by p.name), '[]')
    from projects p
    where p."ownerId" = u.id
  ) as projects
from "user" u
where u.id = :id
```

In Postgres, quote `"user"`, which is a reserved word, and Better Auth's camel-case columns.

## Plugins

After you add a plugin to `auth.ts`, generate again. Better Auth writes only what your database lacks:

```sh
npx auth@latest generate --output auth.sql
cat auth.sql >> reylo/schema.sql && rm auth.sql
```

The organization plugin leaves one foreign key without an index, which `reylo migrate new` refuses. Add the index to `schema.sql`:

`schema.sql`:

```sql
create index on invitation ("inviterId");
```

Query the plugin's tables like any other:

`organizations.ts`:

```ts
import { db } from "./db.ts";
import listOrganizations from "./list_organizations.sql";

const organizations = await db.run(listOrganizations, { userId: session.user.id });
//    ^? const organizations: {
//           id: Id<string, "public.organization.id">;
//           name: string;
//           slug: string;
//           role: string;
//       }[]
```

`list_organizations.sql`:

```sql
select o.id, o.name, o.slug, m.role
from member m
join organization o on o.id = m."organizationId"
where m."userId" = :userId
order by o.name
```
