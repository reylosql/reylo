# Durable Objects

> Use Reylo with Cloudflare Durable Objects SQLite. Covers the Vite plugin, local schema setup, synchronous queries, embedded migrations, tests and blocked functions.

A Durable Object's database is SQLite, so everything on the [SQLite](https://reylo.dev/docs/sqlite) page applies (for shared databases, see [Cloudflare D1](https://reylo.dev/docs/d1)).

| | |
| --- | --- |
| Database | Each Durable Object's own, through `ctx.storage.sql` |
| Bundler | Vite, with Cloudflare's Vite plugin |
| Tests | Vitest inside workerd, with Cloudflare's Vitest plugin |
| Example | [cloudflare-workers](https://github.com/reylosql/reylo/tree/release/examples/cloudflare-workers), a Worker with D1 and a Durable Object that runs locally with no Cloudflare account |

```sql
create table users (
  id integer primary key,
  name text not null,
  email text,
  created_at text not null default current_timestamp
) strict;
```

## Setup

Add Reylo's Vite plugin beside Cloudflare's:

`vite.config.ts`:

```ts
import { cloudflare } from "@cloudflare/vite-plugin";
import { defineConfig } from "vite";
import reylo from "reylo/vite";

export default defineConfig({
  plugins: [reylo(), cloudflare()],
});
```

Two notes on the setup:

- Import each `.sql` file by a relative path. A path through an alias, such as a tsconfig `paths` entry, reaches the Cloudflare plugin's text rule before Reylo.
- A Worker that only uses Durable Objects needs no `nodejs_compat` flag.

## Local database

The type check reads your schema from a local SQLite file. Point [`direct_url`](https://reylo.dev/docs/configuration#direct_url) at it:

`.reylo.yaml`:

```yaml
direct_url: sqlite:./dev.sqlite
```

Your [migrations](https://reylo.dev/docs/durable-objects#migrations) create it:

```sh
reylo migrate dev
```

About that file:

- Set it in `.reylo.yaml`, not in `.env`: Wrangler loads `.env` into the Worker as secrets.
- An object whose tables match D1's can run D1's migrations. An object with tables of its own goes in a folder [with its own `.reylo.yaml`](https://reylo.dev/docs/configuration#multiple-databases), which names a SQLite file made from that object's schema.

## Queries

Pass the object's `ctx.storage`. Calls are synchronous, so there is no promise to await:

`worker.ts`:

```ts
import { DurableObject } from "cloudflare:workers";
import { reylo } from "reylo/durable-objects";
import createUser from "./create_user.sql";
import getUser from "./get_user.sql";

export class Board extends DurableObject {
  db = reylo(this.ctx.storage);

  user(id: number) {
    return this.db.run(getUser, { id });
  }

  // both inserts land, or neither
  addPair() {
    this.db.transaction((tx) => {
      tx.run(createUser, { name: "Ada" });
      tx.run(createUser, { name: "Grace" });
    });
  }
}
```

`get_user.sql`:

```sql
select id, name, email from users where id = :id
```

`create_user.sql`:

```sql
insert into users (name) values (:name)
```

On a Durable Object:

- Each object is a database of its own: before its tables exist, a query fails with the database's own error.
- The storage rounds an integer past 2^53, so Reylo throws rather than return one, even from a `BIGINT` column. A whole number from 2^53 to 2^63 in a column with no type throws too, since it may be such an integer. It can't bind a `bigint` parameter past 2^53 either. Reylo rejects one unless it's written to a `BIGINT` column.

**Blocked functions**

Durable Objects block some of SQLite's functions, such as `json_pretty` and `power`. The type check also runs each query on Cloudflare's SQLite, so a blocked function is a type error.

The check runs when your `package.json` has `wrangler` and its config has a SQLite-backed Durable Object:

`wrangler.jsonc`:

```jsonc
{
  // ...
  // a durable object class with a sqlite database
  "migrations": [{ "tag": "v1", "new_sqlite_classes": ["Board"] }]
}
```

## Migrations

A Durable Object runs its migrations on itself. Pass its storage to `migrate` in its constructor:

`board.ts`:

```ts
import { DurableObject } from "cloudflare:workers";
import { migrate } from "reylo";

export class Board extends DurableObject {
  constructor(ctx: DurableObjectState, env: Env) {
    super(ctx, env);
    migrate(ctx.storage);
  }
}
```

How the migrations reach the object:

- Reylo's bundler plugin bundles your locked migrations, in the lock's order. A bundle that never calls `migrate` leaves them out.
- Where `reylo migrate deploy` would refuse your files, `migrate` throws the same refusal and runs nothing. A migration the lock doesn't list yet is one such case.
- Each object runs the ones it hasn't run when it starts, each in a transaction. It records them in `__reylo_migrations`, so a deploy reaches every object the next time it runs.
- An object that ran an edited migration or split from the bundle's history throws and runs nothing. On a rollback, where newer migrations ran after the bundle's, `migrate` warns and runs nothing instead of throwing. Queries on the older code that read what those migrations changed fail when they run.

A bundle holds one project's migrations. For an object in a folder [of its own](https://reylo.dev/docs/durable-objects#local-database), name that folder:

`vite.config.ts`:

```ts
export default defineConfig({
  plugins: [reylo({ project: "src/board" }), cloudflare()],
});
```

Two objects with different migrations need a Worker each.

Durable Objects keep foreign keys enabled during migrations. When `reylo migrate new` rebuilds a table, it rebuilds the tables that reference it too. A hand-written table rebuild that drops a referenced table fails and rolls back, or cascades deletes and nulls under `on delete cascade` / `on delete set null`.

> **Migrations can delete rows in other tables.** In Reylo 0.13 and earlier, a migration that removes a table can also delete rows from tables that reference it with `on delete cascade`. Nothing warns about it.
> 
> Make the change in two migrations:
> 
> 1. Remove the columns that reference the table.
> 2. Remove the table, and make any other changes.
> 
> On 0.8 or 0.9, upgrade first. Two migrations aren't enough there.
> 
> A migration that only changes a table can delete rows too. If the table references itself with `on delete cascade`, rebuilding it runs its delete triggers. Add `drop trigger <name>;` for each one at the top of the migration, which already creates them again at the end.

## Tests

Run the tests inside workerd with Cloudflare's Vitest plugin, and Reylo's beside it:

`vitest.config.ts`:

```ts
import { cloudflareTest } from "@cloudflare/vitest-plugin";
import { defineConfig } from "vitest/config";
import reylo from "reylo/vite";

export default defineConfig({
  plugins: [
    reylo(),
    cloudflareTest({ wrangler: { configPath: "./wrangler.jsonc" } }),
  ],
});
```

Wrangler makes every imported `.sql` file a text module. The Vitest plugin applies that rule before any Vite plugin runs. List Wrangler's other text types so that `.sql` is left to Reylo:

`wrangler.jsonc`:

```jsonc
{
  // ...
  // wrangler's default text types, without .sql
  "rules": [{ "type": "Text", "globs": ["**/*.txt", "**/*.html"] }]
}
```

## Without Vite

Wrangler's own bundler takes no plugins: build with esbuild and Reylo's esbuild plugin, as on [Cloudflare D1](https://reylo.dev/docs/d1#without-vite). The esbuild plugin puts your migrations in the bundle too.
