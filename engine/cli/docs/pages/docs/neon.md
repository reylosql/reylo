# Neon

> Use Reylo with Neon. Covers direct vs pooled connection strings, Neon's serverless HTTP and WebSocket drivers, pg and postgres.js, and database branches.

Neon is Postgres, so everything on the [Postgres](https://reylo.dev/docs/postgres) page holds for it.

| | |
| --- | --- |
| Dialect | Postgres |
| The type check reads | The direct connection string, through [`direct_url`](https://reylo.dev/docs/configuration#direct_url) |
| Queries run on | `@neondatabase/serverless`, `pg`, postgres.js or Drizzle Postgres, through the pooled connection string |
| Transactions | On a `Pool`'s client over a WebSocket, not on `neon()` over HTTP |
| Branches | Each has connection strings of its own, to type against its schema |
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

- Neon's pooler is PgBouncer in transaction mode. Your app's queries can go through it. The type check can fail there, and [migrations](https://reylo.dev/docs/migrate) refuse it, since the pooler shares sessions between clients.
- Without this line, Reylo reads `DATABASE_URL` and nothing else. Neon's Vercel integration names the direct string `DATABASE_URL_UNPOOLED`.
- The type check takes the string as Neon writes it, [TLS settings](https://reylo.dev/docs/configuration#direct_url) included.

## Serverless driver

Pass `neon()` from `@neondatabase/serverless`, which sends each query over HTTP:

`main.ts`:

```ts
import { neon } from "@neondatabase/serverless";
import { reylo } from "reylo/adapters/neon";
import getUser from "./get_user.sql";

const db = reylo(neon(process.env.DATABASE_URL!));
const user = await db.run(getUser, { id: 1 });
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

Reylo also takes a `Pool` or `Client` from the same package, which connect over a WebSocket. Pass those to `reylo/adapters/pg`.

## Transactions

A transaction needs a connection, which a `Pool` holds:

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

## TCP drivers

Over TCP, use the pooled connection string. Make a `pg` pool, a postgres.js client or a Drizzle Postgres pool, or in Rust an sqlx pool:

**pg**:

```ts
import pg from "pg";
import { reylo } from "reylo/adapters/pg";
import getUser from "./get_user.sql";

const db = reylo(new pg.Pool({ connectionString: process.env.DATABASE_URL! }));
const user = await db.run(getUser, { id: 1 });
```

`postgres.js`:

```ts
import postgres from "postgres";
import { reylo } from "reylo/adapters/postgres";
import getUser from "./get_user.sql";

const db = reylo(postgres(process.env.DATABASE_URL!));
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
- postgres.js: in `db.begin()`
- Drizzle Postgres: in `db.transaction()`
- sqlx: in `db.begin()` ([Rust](https://reylo.dev/docs/rust#transactions))

## Branches

Neon's CLI prints a branch's direct connection string:

**Terminal**:

```sh
# add --pooled for the pooled one
neon connection-string my-branch
```

To type against your own branch, set it in `.env.local`, which Reylo reads before `.env`:

`.env.local`:

```sh
DATABASE_URL_UNPOOLED=postgresql://…@ep-mine.us-east-2.aws.neon.tech/neondb
```

A branch starts with its parent's schema, so run your migrations on it before the type check reads it.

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

- The action's `db_url` is the branch's direct connection string, and `db_url_pooled` its pooled one.
- Neon's Vercel integration can also create a branch for each preview deployment, with its own `DATABASE_URL_UNPOOLED`. It starts with its parent's schema, so [run the build on a dry run of the deploy](https://reylo.dev/docs/deployment#build-before-migrate).

## Edge runtimes

Neon's driver connects over HTTP and WebSockets, so it runs where TCP doesn't, such as a Cloudflare Worker:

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

- No `nodejs_compat` flag is needed, only the [Vite plugin](https://reylo.dev/docs/d1#setup) to load `.sql` files.
- Use it the same way on [Next.js](https://reylo.dev/docs/nextjs)'s edge runtime.
- In an edge runtime, connect, use and close a `Pool` or `Client` within one request.
