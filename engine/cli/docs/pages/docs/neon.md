# Neon

> Use Reylo with Neon. Covers direct vs pooled connection strings, Neon's serverless HTTP and WebSocket drivers, pg and postgres.js, and database branches.

Neon is Postgres, so everything on the [Postgres](https://reylo.dev/docs/postgres) page applies.

| | |
| --- | --- |
| Dialect | Postgres |
| The type check reads | The direct connection string, through [`direct_url`](https://reylo.dev/docs/configuration#direct_url) |
| Queries run on | Reylo's [client](https://reylo.dev/docs/typescript/client), or an [adapter](https://reylo.dev/docs/typescript/adapters) for Neon's own driver, `pg`, or Drizzle Postgres, through the pooled connection string |
| Transactions | On Reylo's client, or on a `Pool` of Neon's own driver, not on `neon()` over HTTP |
| Branches | Each has its own connection strings, so you can type against its schema |
| Edge runtimes | Neon's driver, on [Next.js](https://reylo.dev/docs/nextjs)'s edge runtime and in [Cloudflare Workers](https://reylo.dev/docs/d1#setup) |

```sql
create table users (
  id serial primary key,
  name text not null,
  email text
);
```

## Connection strings

Neon gives each branch two connection strings. The pooled one's host ends in `-pooler`:

`.env`:

```sh
# pooled, for your app
DATABASE_URL=postgresql://…@ep-name-pooler.us-east-2.aws.neon.tech/neondb
# direct, for the type check
DATABASE_URL_UNPOOLED=postgresql://…@ep-name.us-east-2.aws.neon.tech/neondb
```

Point [`direct_url`](https://reylo.dev/docs/configuration#direct_url) at the direct one:

`.reylo.yaml`:

```yaml
direct_url: ${DATABASE_URL_UNPOOLED}
```

Why the direct connection:

- Neon's pooler is PgBouncer in transaction mode, which shares sessions between clients. It's fine for your app's queries. The type check can fail there, and [migrations](https://reylo.dev/docs/migrate) refuse it.
- Without this line, Reylo reads only `DATABASE_URL`. Neon's Vercel integration names the direct string `DATABASE_URL_UNPOOLED`.
- Paste the string as Neon writes it, [TLS settings](https://reylo.dev/docs/configuration#direct_url) included.

## Queries

Reylo's client connects through the pooled connection string:

`main.ts`:

```ts
import { sql } from "reylo/postgres";
import getUser from "./get_user.sql";

const user = await sql.run(getUser, { id: 1 });
//    ^? const user: {
//           id: Id<number, "public.users.id">;
//           name: string;
//           email: string | null;
//       } | null
```

`get_user.sql`:

```sql
select id, name, email
from users
where id = :id
```

On an edge runtime, which has no TCP, use Neon's serverless driver.

## Serverless driver

To send each query over HTTP, pass `neon()` from `@neondatabase/serverless`:

`main.ts`:

```ts
import { neon } from "@neondatabase/serverless";
import { reylo } from "reylo/adapters/neon";
import getUser from "./get_user.sql";

const db = reylo(neon(process.env.DATABASE_URL!));
const user = await db.run(getUser, { id: 1 });
```

A `Pool` or `Client` from the same package connects over a WebSocket. Pass those to `reylo/adapters/pg`.

## Transactions

With the serverless driver, transactions need a connection. Pass a `Pool`:

`main.ts`:

```ts
import { Pool } from "@neondatabase/serverless";
import { reylo } from "reylo/adapters/pg";
import createUser from "./create_user.sql";

const db = reylo(new Pool({ connectionString: process.env.DATABASE_URL! }));

// both inserts land, or neither
await db.transaction(async (tx) => {
  await tx.run(createUser, { name: "Ada" });
  await tx.run(createUser, { name: "Grace" });
});
```

`create_user.sql`:

```sql
insert into users (name)
values (:name)
returning id
```

Over HTTP, send several queries as one transaction with [`.batch()`](https://reylo.dev/docs/typescript/api#batch). It needs `@neondatabase/serverless` 0.9.5 or later:

`main.ts`:

```ts
import { neon } from "@neondatabase/serverless";
import { reylo } from "reylo/adapters/neon";
import createUser from "./create_user.sql";

const db = reylo(neon(process.env.DATABASE_URL!));

const [ada, grace] = await db.batch([
  createUser.bindParams({ name: "Ada" }),
  createUser.bindParams({ name: "Grace" }),
]);
```

## Your own driver

To use a client you already have, pass a `pg` pool or a Drizzle Postgres pool, or in Rust an sqlx pool:

**pg**:

```ts
import pg from "pg";
import { reylo } from "reylo/adapters/pg";
import getUser from "./get_user.sql";

const db = reylo(new pg.Pool({ connectionString: process.env.DATABASE_URL! }));
const user = await db.run(getUser, { id: 1 });
```

**Drizzle Postgres**:

```ts
import { Pool } from "drizzle-orm/postgres/client";
import { reylo } from "reylo/adapters/drizzle";
import getUser from "./get_user.sql";

const db = reylo(new Pool({ url: process.env.DATABASE_URL! }));
const user = await db.run(getUser, { id: 1 });
```

**sqlx**:

```rust
#[reylo::sql("select id, name, email from users where id = :id")]
pub mod get_user {}

// sqlx with its "tls-rustls" feature: Neon requires TLS
let db = sqlx::PgPool::connect(&std::env::var("DATABASE_URL")?).await?;
let user = get_user::Query { id: 1 }.run(&db).await?;
```

Each [driver](https://reylo.dev/docs/postgres#drivers) runs a transaction its own way:

- `pg`: on a client checked out of the pool
- Drizzle Postgres: in `db.transaction()`
- sqlx: in `db.begin()` ([Rust](https://reylo.dev/docs/rust#transactions))

## Branches

Neon's CLI prints a branch's direct connection string:

**Terminal**:

```sh
# add --pooled for the pooled one
neon connection-string my-branch
```

To type against your own branch, set it in `.env.local`. Reylo reads it before `.env`:

`.env.local`:

```sh
DATABASE_URL_UNPOOLED=postgresql://…@ep-mine.us-east-2.aws.neon.tech/neondb
```

A branch starts with its parent's schema. Run your migrations on it before the type check.

## Pull requests

In CI, create a branch for each pull request with Neon's GitHub Action. Migrate it, then type-check against it:

`.github/workflows/ci.yml`:

```yaml
on: pull_request
jobs:
  check:
    runs-on: ubuntu-latest
    steps:
      # ...
      - id: branch
        uses: neondatabase/create-branch-action@v6
        with:
          project_id: ${{ vars.NEON_PROJECT_ID }}
          api_key: ${{ secrets.NEON_API_KEY }}
          branch_name: pr-${{ github.event.number }}
      - env:
          DATABASE_URL_UNPOOLED: ${{ steps.branch.outputs.db_url }}
        # your migrations, then the type check and the build
        run: |
          npm run migrate
          npm run typecheck
          npm run build
```

Delete the branch when the pull request closes:

`.github/workflows/cleanup.yml`:

```yaml
on:
  pull_request:
    types: [closed]
jobs:
  delete:
    runs-on: ubuntu-latest
    steps:
      - uses: neondatabase/delete-branch-action@v3
        with:
          project_id: ${{ vars.NEON_PROJECT_ID }}
          api_key: ${{ secrets.NEON_API_KEY }}
          branch: pr-${{ github.event.number }}
```

What the action gives you:

- The action's `db_url` is the branch's direct connection string. Its `db_url_pooled` is the pooled one.
- Neon's Vercel integration can also create a branch for each preview deployment, with its own `DATABASE_URL_UNPOOLED`. The branch starts with its parent's schema, so [run the build on a dry run of the deploy](https://reylo.dev/docs/deployment#build-before-migrate).

## Edge runtimes

Neon's driver connects over HTTP and WebSockets. Use it where TCP doesn't work, such as in a Cloudflare Worker:

`worker.ts`:

```ts
import { neon } from "@neondatabase/serverless";
import { reylo } from "reylo/adapters/neon";
import getUser from "./get_user.sql";

export default {
  async fetch(request: Request, env: { DATABASE_URL: string }) {
    const db = reylo(neon(env.DATABASE_URL));
    return Response.json(await db.run(getUser, { id: 1 }));
  },
};
```

In a Worker:

- You don't need the `nodejs_compat` flag, only the [Vite plugin](https://reylo.dev/docs/d1#setup) to load `.sql` files.
- Neon's driver works the same way on [Next.js](https://reylo.dev/docs/nextjs)'s edge runtime.
- In an edge runtime, connect, use, and close a `Pool` or `Client` within one request.
