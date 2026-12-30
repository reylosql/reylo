# Better Auth

> Run Better Auth on your Reylo connection. Migrate its tables with your own, and write typed queries that join users to your data.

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

Pass your Reylo connection to `reyloAdapter()`:

`auth.ts`:

```ts
import { betterAuth } from "better-auth";
import { reyloAdapter } from "reylo/better-auth";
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

## Schema `auth.sql`

Write Better Auth's tables to `reylo/auth.sql`:

```sh
npx auth@latest generate
```

Tell Reylo to read them before your own [`schema.sql`](https://reylo.dev/docs/migrate):

`.reylo.yaml`:

```yaml
migrate:
  schema: $(cat reylo/auth.sql reylo/schema.sql)
```

Your tables can reference Better Auth's:

`reylo/schema.sql`:

```sql
create table projects (
  id uuid primary key default gen_random_uuid(),
  "ownerId" text not null references "user" (id) on delete cascade,
  name text not null
);

create index on projects ("ownerId");
```

Write the migration and run it:

```sh
reylo migrate new add_auth
reylo migrate dev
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

Each run writes the whole of `auth.sql`, so don't edit it by hand.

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

- Synchronous SQLite drivers, such as `better-sqlite3` and `node:sqlite`
- Cloudflare D1 and Durable Objects
- Neon's `neon()` function
