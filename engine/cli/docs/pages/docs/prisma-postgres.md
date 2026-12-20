# Prisma Postgres

> Use Reylo with Prisma Postgres. Covers direct and pooled connection strings, pg and postgres.js, Reylo Migrate, shadow databases, and roles and grants.

Prisma Postgres is Postgres, so everything on the [Postgres](https://reylo.dev/docs/postgres) page holds for it. If you're moving from Prisma ORM, see [Migrating from Prisma](https://reylo.dev/docs/prisma).

| | |
| --- | --- |
| Dialect | Postgres |
| The type check reads | The direct connection string, through [`direct_url`](https://reylo.dev/docs/configuration#direct_url) |
| Queries run on | `pg` or postgres.js, through the pooled connection string |
| Migrations | [`reylo migrate`](https://reylo.dev/docs/migrate) on the direct host (`pooled.db.prisma.io` is refused) |
| Not supported | `create role`, `grant`, and `revoke`, which Prisma Postgres refuses |

```sql
create table users (
  id serial primary key,
  name text not null,
  email text
);
```

## Connection strings

Prisma Postgres gives each database two hosts. The pooled host starts with `pooled`:

`.env`:

```sh
# pooled, for your app
DATABASE_URL=postgres://…@pooled.db.prisma.io:5432/postgres?sslmode=require
# direct, for the type check and migrations
DIRECT_URL=postgres://…@db.prisma.io:5432/postgres?sslmode=require
```

Point [`direct_url`](https://reylo.dev/docs/configuration#direct_url) at the direct host:

`.reylo.yaml`:

```yaml
direct_url: ${DIRECT_URL}
```

Why the direct connection:

- The pooled host runs [PgBouncer in transaction mode](https://www.prisma.io/docs/postgres/database/connection-pooling). Your app's queries can use it, while [migrations](https://reylo.dev/docs/prisma-postgres#migrations) refuse it, since it shares sessions between clients.
- Without `direct_url`, Reylo reads `DATABASE_URL` alone.
- Both hosts require TLS. The type check uses Prisma's connection string as written, [TLS settings](https://reylo.dev/docs/configuration#direct_url) included.

To try Reylo on a temporary database, create one from your terminal. The command prints the direct connection string:

**Terminal**:

```sh
npx create-db@latest
```

## Drivers

Run queries with `pg` or postgres.js through the pooled connection string:

**pg**:

```ts
import pg from "pg";
import getUser from "./get_user.sql";

const db = new pg.Pool({ connectionString: process.env.DATABASE_URL });
const user = await getUser.run(db, { id: 1 });
//    ^? const user: {
//           id: Id<number, "public.users.id">;
//           name: string;
//           email: string | null;
//       } | null
```

`postgres.js`:

```ts
import postgres from "postgres";
import getUser from "./get_user.sql";

const db = postgres(process.env.DATABASE_URL);
const user = await getUser.run(db, { id: 1 });
```

`get_user.sql`:

```sql
select id, name, email
from users
where id = :id
```

Through the pooled host:

- Queries run on both drivers with their default settings, including prepared statements.
- Each [driver](https://reylo.dev/docs/postgres#drivers) runs a transaction its own way: `pg` on a checked-out client, postgres.js in `db.begin()`.
- With `sslmode=require`, `pg` 8 prints a warning about future SSL mode changes. Use `sslmode=verify-full` to keep today's behavior.

## Migrations

Run [Reylo Migrate](https://reylo.dev/docs/migrate) against the direct host:

**Terminal**:

```sh
reylo migrate init
```

Migrations on Prisma Postgres:

- Both `reylo migrate` and `migrate(client)` refuse `pooled.db.prisma.io` before running and point to `db.prisma.io`. From code, pass a `pg` pool or postgres.js client on the direct host ([Programmatic API](https://reylo.dev/docs/migrate/postgres#programmatic-api)).
- Reylo Migrate leaves Prisma Postgres's built-in `prisma_postgres` extension to the platform. Running `reylo migrate init` omits it, migrations never drop it, and `shadow_url` works against another Postgres server. A project an earlier `reylo migrate init` started has `create extension if not exists prisma_postgres with schema public;` in `schema.sql` and in its `init.sql`. Delete the line from `schema.sql`, and keep its shadow databases on Prisma Postgres, where `init.sql` still runs.
- Your role can create databases, so [shadow databases](https://reylo.dev/docs/migrate/postgres#shadow-databases) run on the same server with no `shadow_url`. Reylo caches shadows beside your database as `reylo_cache_…`.

## Roles and grants

Prisma Postgres refuses `create role`, `grant`, and `revoke`:

- Running `create role` fails with `"restricted superuser cannot create roles"`.
- Running `grant` or `revoke` fails with `"restricted superuser cannot grant or revoke privileges"`. A grant in `schema.sql` fails `reylo migrate new` on the shadow database, and one in a migration fails when it runs.
- Leave roles and grants out of `schema.sql` and migrations. Row level security policies work as on any Postgres.
