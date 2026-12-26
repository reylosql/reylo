# Better Auth

> Run Better Auth on your Reylo connection. Keep its tables in schema.sql, and write typed queries that join users to your own tables.

Run [Better Auth](https://www.better-auth.com) on your Reylo connection.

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

Install the adapter:

```sh
npm install better-auth @reylosql/better-auth
```

Then pass it your Reylo connection:

`auth.ts`:

```ts
import { betterAuth } from "better-auth";
import { reyloAdapter } from "@reylosql/better-auth";
import { db } from "./db.ts";

export const auth = betterAuth({
  database: reyloAdapter(db),
  emailAndPassword: { enabled: true },
});
```

`db.ts`:

```ts
import pg from "pg";
import { reylo } from "reylo/adapters/pg";

export const db = reylo(new pg.Pool({ connectionString: process.env.DATABASE_URL! }));
```

Any Reylo driver works on Postgres, MySQL, SQLite, and SQL Server.

In a new app on `mysql2`, set the pool's time zone to UTC, so that dates read the same on every machine:

`db.ts`:

```ts
createPool({ uri: process.env.DATABASE_URL!, timezone: "Z" })
```

## Schema `schema.sql`

Write Better Auth's tables into [`schema.sql`](https://reylo.dev/docs/migrate):

```sh
npx auth@latest generate
```

They go in a section of their own, and the rest of the file stays as it is:

`reylo/schema.sql`:

```sql
-- better-auth: written by `npx auth generate`, which replaces everything down to the end line
create table "user" (
  "id" text not null primary key,
  "name" text not null,
  "email" text not null unique,
  ...
);
...
-- better-auth: end

create table projects (
  id uuid primary key default gen_random_uuid(),
  "ownerId" text not null references "user" (id) on delete cascade,
  name text not null
);
```

If the file already has some of these tables, only what they lack is added. Write the migration and run it:

```sh
reylo migrate new add_auth
reylo migrate dev
```

If your schema file is somewhere else, name it:

`auth.ts`:

```ts
reyloAdapter(db, { schema: "db/schema.sql" })
```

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

After you add a plugin to `auth.ts`, generate and migrate again:

```sh
npx auth@latest generate
reylo migrate new add_organizations
reylo migrate dev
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

## Hooks

To write to your own tables once a sign-up commits, use an `after` hook:

`auth.ts`:

```ts
import createProject from "./create_project.sql";

export const auth = betterAuth({
  database: reyloAdapter(db),
  databaseHooks: {
    user: {
      create: {
        after: async (user) => {
          await db.run(createProject, { ownerId: user.id, name: "My first project" });
        },
      },
    },
  },
});
```

When `auth.ts` imports a query, generate with Reylo's preload:

```sh
NODE_OPTIONS="--import reylo/register" npx auth@latest generate
```

## Transactions

Better Auth signs a user up in one transaction. These drivers can't hold one open, so a sign-up that fails part-way can leave its user behind:

- Cloudflare D1 and Durable Objects
- Neon's `neon()` function
