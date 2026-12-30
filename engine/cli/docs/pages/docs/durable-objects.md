# Durable Objects

> Use Reylo with Cloudflare Durable Objects SQLite. Covers the Vite plugin, local schema setup, synchronous queries, embedded migrations, tests and blocked functions.

A Durable Object's database is SQLite, so everything on the [SQLite](https://reylo.dev/docs/sqlite) page applies. For shared databases, see [Cloudflare D1](https://reylo.dev/docs/d1).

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

- Import each `.sql` file by a relative path. Don't use an alias, such as a tsconfig `paths` entry. The Cloudflare plugin's text rule would load the file before Reylo.
- A Worker that only uses Durable Objects doesn't need the `nodejs_compat` flag.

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

- Set it in `.reylo.yaml`, not in `.env`. Wrangler loads `.env` into the Worker as secrets.
- If an object's tables match D1's, it can run D1's migrations. If it has tables of its own, put it in a folder [with its own `.reylo.yaml`](https://reylo.dev/docs/configuration#multiple-databases). Point that file at a SQLite file made from the object's schema.

## Queries

Pass the object's `ctx.storage`. Calls are synchronous, so there's no promise to await:

`worker.ts`:

```ts
import { DurableObject } from "cloudflare:workers";
import { reylo } from "reylo/adapters/durable-objects";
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

- Each object is its own database. Until its tables exist, queries fail with the database's own error.
- The storage rounds integers past 2^53, so Reylo throws instead, even for a `BIGINT` column. In a column with no type, a whole number from 2^53 to 2^63 throws too, since it may be a rounded one. The storage can't bind a `bigint` parameter past 2^53 either. Reylo rejects one unless it's written to a `BIGINT` column.

**Blocked functions**

Durable Objects block some of SQLite's functions, such as `json_pretty` and `power`. The type check also runs each query on Cloudflare's SQLite, so calling a blocked function is a type error.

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

- Reylo's bundler plugin bundles your locked migrations, in the lock's order. If the bundle never calls `migrate`, they're left out.
- If `reylo migrate deploy` would refuse your files, `migrate` throws the same refusal and runs nothing. An example is a migration the lock doesn't list yet.
- When an object starts, it runs the migrations it hasn't run, each in a transaction. It records them in `__reylo_migrations`. So a deploy reaches each object the next time it runs.
- If an object ran an edited migration, or split from the bundle's history, `migrate` throws and runs nothing. After a rollback, where the object ran newer migrations than the bundle has, `migrate` warns and runs nothing. Queries in the older code fail if they read what those migrations changed.
- An object doesn't check for the `__protected` table that [guards a database](https://reylo.dev/docs/migrate/cli#protect). A migration that drops a column always runs.

A bundle holds one project's migrations. For an object in a folder [of its own](https://reylo.dev/docs/durable-objects#local-database), name that folder:

`vite.config.ts`:

```ts
export default defineConfig({
  plugins: [reylo({ project: "src/board" }), cloudflare()],
});
```

Two objects with different migrations need a Worker each.

Durable Objects keep foreign keys on during migrations. When `reylo migrate new` rebuilds a table, it also rebuilds the tables that reference it. A hand-written rebuild that drops a referenced table fails and rolls back. Under `on delete cascade` or `on delete set null`, it cascades the deletes or nulls instead.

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

Wrangler turns every imported `.sql` file into a text module. The Vitest plugin applies that rule before any Vite plugin runs. To leave `.sql` to Reylo, list only Wrangler's other text types:

`wrangler.jsonc`:

```jsonc
{
  // ...
  // wrangler's default text types, without .sql
  "rules": [{ "type": "Text", "globs": ["**/*.txt", "**/*.html"] }]
}
```

## Without Vite

Wrangler's own bundler takes no plugins. Build with esbuild and Reylo's esbuild plugin, as on [Cloudflare D1](https://reylo.dev/docs/d1#without-vite). The esbuild plugin puts your migrations in the bundle too.
