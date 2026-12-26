# Database per tenant

> Keep each tenant's own SQLite database on the latest schema with Reylo Migrate.

Call `migrate(db)` whenever you open a tenant's SQLite file:

**better-sqlite3**:

```ts
import Database from "better-sqlite3";
import { migrate } from "reylo";

const db = new Database(`tenants/${id}.db`);
const ran = await migrate(db); // [] once the file is current
```

**node:sqlite**:

```ts
import { DatabaseSync } from "node:sqlite";
import { migrate } from "reylo";

const db = new DatabaseSync(`tenants/${id}.db`);
const ran = await migrate(db); // [] once the file is current
```

**bun:sqlite**:

```ts
import { Database } from "bun:sqlite";
import { migrate } from "reylo";

const db = new Database(`tenants/${id}.db`);
const ran = await migrate(db); // [] once the file is current
```

**@tursodatabase/database**:

```ts
import { connect } from "@tursodatabase/database";
import { migrate } from "reylo";

const db = await connect(`tenants/${id}.db`);
const ran = await migrate(db); // [] once the file is current
```

Each file keeps its own history, and updates when you call `migrate(db)`:

- **Per-file history:** Each database records the migrations it ran in `__reylo_migrations`, and runs only pending ones. A migration commits with its history row. If one fails, it rolls back, and the next open tries it again. Any that ran before it stay applied.
- **One schema, many files:** Write and lock migrations against a single development file with `reylo migrate new` and `reylo migrate dev` ([Reylo Migrate](https://reylo.dev/docs/migrate)).
- **No CLI binary at run time:** The preview [programmatic API](https://reylo.dev/docs/migrate/sqlite#programmatic-api) runs in WebAssembly on Node, Bun, and Deno. Reylo's [bundler plugins](https://reylo.dev/docs/migrate/sqlite#bundler-integration) embed your locked migrations in the bundle. Unbundled apps read `reylo/` from disk.
- **Cloudflare Durable Objects:** A Durable Object for each tenant works the same way. Call `migrate(ctx.storage)` in the constructor ([Durable Objects](https://reylo.dev/docs/durable-objects#migrations)).
