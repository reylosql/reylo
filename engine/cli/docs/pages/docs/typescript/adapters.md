# Adapters

> Run imported SQL files on the database client you already have, from pg and mysql2 to Neon, PlanetScale, Cloudflare D1, Drizzle, and Knex.

To run queries on a client you already have, wrap it once with its driver's `reylo()`:

`main.ts`:

```ts
import pg from "pg";
import { reylo } from "reylo/adapters/pg";
import getUser from "./get_user.sql";

const db = reylo(new pg.Pool({ connectionString: process.env.DATABASE_URL! }));

const user = await db.run(getUser, { id: 1 });
```

Run queries on it with Reylo's [methods](https://reylo.dev/docs/typescript/api), as on Reylo's own [clients](https://reylo.dev/docs/typescript/client). Your bundle includes only the driver you import.

## Postgres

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

`Bun.sql`:

```ts
import { SQL } from "bun";
import { reylo } from "reylo/adapters/bun-sql";
import getUser from "./get_user.sql";

const db = reylo(new SQL(process.env.DATABASE_URL!));

const user = await db.run(getUser, { id: 1 });
```

**PGlite**:

```ts
import { PGlite } from "@electric-sql/pglite";
import { reylo } from "reylo/adapters/pglite";
import getUser from "./get_user.sql";

const db = reylo(new PGlite("./pgdata"));

const user = await db.run(getUser, { id: 1 });
```

**Neon**:

```ts
import { neon } from "@neondatabase/serverless";
import { reylo } from "reylo/adapters/neon";
import getUser from "./get_user.sql";

// each query over HTTP; its Pool, over a WebSocket, goes to reylo/adapters/pg
const db = reylo(neon(process.env.DATABASE_URL!));

const user = await db.run(getUser, { id: 1 });
```

**pg-promise**:

```ts
import pgPromise from "pg-promise";
import { reylo } from "reylo/adapters/pg-promise";
import getUser from "./get_user.sql";

const pgp = pgPromise();
const db = reylo(pgp(process.env.DATABASE_URL!));

const user = await db.run(getUser, { id: 1 });
```

**Slonik**:

```ts
import { createPool } from "slonik";
import { reylo } from "reylo/adapters/slonik";
import getUser from "./get_user.sql";

const db = reylo(await createPool(process.env.DATABASE_URL!));

const user = await db.run(getUser, { id: 1 });
```

**@vercel/postgres**:

```ts
// deprecated on npm; type-checked against Reylo, not run in its tests
import { sql } from "@vercel/postgres";
import { reylo } from "reylo/adapters/pg";
import getUser from "./get_user.sql";

const db = reylo(sql);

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

**Drizzle**:

```ts
import { drizzle } from "drizzle-orm/node-postgres";
import { reylo } from "reylo/adapters/pg";
import getUser from "./get_user.sql";

// the entry point of the driver under Drizzle: here, pg
const db = reylo(drizzle(process.env.DATABASE_URL!));

const user = await db.run(getUser, { id: 1 });
```

**Knex**:

```ts
import knex from "knex";
import { reylo } from "reylo/adapters/knex";
import getUser from "./get_user.sql";

const db = reylo(knex({ client: "pg", connection: process.env.DATABASE_URL! }));

const user = await db.run(getUser, { id: 1 });
```

**Effect**:

```ts
import { Effect, Redacted } from "effect";
import { PgClient } from "@effect/sql-pg";
import { effect } from "reylo/effect";
import getUser from "./get_user.sql";

const db = PgClient.layer({ url: Redacted.make(process.env.DATABASE_URL!) });

const program = Effect.gen(function* () {
  const user = yield* effect(getUser, { id: 1 });
});

await Effect.runPromise(program.pipe(Effect.provide(db)));
```

## MySQL

**mysql2**:

```ts
import mysql from "mysql2/promise";
import { reylo } from "reylo/adapters/mysql2";
import getUser from "./get_user.sql";

const db = reylo(mysql.createPool(process.env.DATABASE_URL!));

const user = await db.run(getUser, { id: 1 });
```

**mariadb**:

```ts
// mariadb takes only a mariadb:// URL, which Reylo reads as MySQL
import mariadb from "mariadb";
import { reylo } from "reylo/adapters/mariadb";
import getUser from "./get_user.sql";

const db = reylo(mariadb.createPool(process.env.DATABASE_URL!));

const user = await db.run(getUser, { id: 1 });
```

**PlanetScale**:

```ts
import { connect } from "@planetscale/database";
import { reylo } from "reylo/adapters/planetscale";
import getUser from "./get_user.sql";

const db = reylo(connect({ url: process.env.DATABASE_URL! }));

const user = await db.run(getUser, { id: 1 });
```

`Bun.sql`:

```ts
import { SQL } from "bun";
import { reylo } from "reylo/adapters/bun-sql";
import getUser from "./get_user.sql";

const db = reylo(new SQL(process.env.DATABASE_URL!));

const user = await db.run(getUser, { id: 1 });
```

**Drizzle**:

```ts
import { drizzle } from "drizzle-orm/mysql2";
import { reylo } from "reylo/adapters/mysql2";
import getUser from "./get_user.sql";

// the entry point of the driver under Drizzle: here, mysql2
const db = reylo(drizzle(process.env.DATABASE_URL!));

const user = await db.run(getUser, { id: 1 });
```

**Knex**:

```ts
import knex from "knex";
import { reylo } from "reylo/adapters/knex";
import getUser from "./get_user.sql";

const db = reylo(knex({ client: "mysql2", connection: process.env.DATABASE_URL! }));

const user = await db.run(getUser, { id: 1 });
```

**Effect**:

```ts
import { Effect, Redacted } from "effect";
import { MysqlClient } from "@effect/sql-mysql2";
import { effect } from "reylo/effect";
import getUser from "./get_user.sql";

const db = MysqlClient.layer({ url: Redacted.make(process.env.DATABASE_URL!) });

const program = Effect.gen(function* () {
  const user = yield* effect(getUser, { id: 1 });
});

await Effect.runPromise(program.pipe(Effect.provide(db)));
```

## SQLite

**better-sqlite3**:

```ts
import Database from "better-sqlite3";
import { reylo } from "reylo/adapters/better-sqlite3";
import getUser from "./get_user.sql";

const db = reylo(new Database("app.db"));

const user = db.run(getUser, { id: 1 });
```

**node:sqlite**:

```ts
import { DatabaseSync } from "node:sqlite";
import { reylo } from "reylo/adapters/node-sqlite";
import getUser from "./get_user.sql";

const db = reylo(new DatabaseSync("app.db"));

const user = db.run(getUser, { id: 1 });
```

**bun:sqlite**:

```ts
import { Database } from "bun:sqlite";
import { reylo } from "reylo/adapters/bun-sqlite";
import getUser from "./get_user.sql";

const db = reylo(new Database("app.db"));

const user = db.run(getUser, { id: 1 });
```

`Bun.sql`:

```ts
import { SQL } from "bun";
import { reylo } from "reylo/adapters/bun-sql";
import getUser from "./get_user.sql";

const db = reylo(new SQL({ adapter: "sqlite", filename: "app.db" }));

const user = await db.run(getUser, { id: 1 });
```

**libSQL**:

```ts
import { createClient } from "@libsql/client";
import { reylo } from "reylo/adapters/libsql";
import getUser from "./get_user.sql";

const db = reylo(createClient({ url: "file:app.db" }));

const user = await db.run(getUser, { id: 1 });
```

**Turso engine**:

```ts
import { connect } from "@tursodatabase/database";
import { reylo } from "reylo/adapters/turso";
import getUser from "./get_user.sql";

const db = reylo(await connect("app.db"));

const user = await db.run(getUser, { id: 1 });
```

**SQLite Wasm**:

```ts
import sqlite3InitModule from "@sqlite.org/sqlite-wasm";
import { reylo } from "reylo/adapters/sqlite-wasm";
import getUser from "./get_user.sql";

const sqlite3 = await sqlite3InitModule();
const db = reylo(new sqlite3.oo1.OpfsDb("/app.db"));

const user = db.run(getUser, { id: 1 });
```

**Cloudflare D1**:

```ts
import type { D1Database } from "@cloudflare/workers-types";
import { reylo } from "reylo/adapters/d1";
import getUser from "./get_user.sql";

export default {
  async fetch(request: Request, env: { DB: D1Database }) {
    const db = reylo(env.DB);
    return Response.json(await db.run(getUser, { id: 1 }));
  },
};
```

**Durable Objects**:

```ts
import { DurableObject } from "cloudflare:workers";
import { reylo } from "reylo/adapters/durable-objects";
import getUser from "./get_user.sql";

export class Board extends DurableObject {
  db = reylo(this.ctx.storage);

  user(id: number) {
    return this.db.run(getUser, { id });
  }
}
```

**sqlite3**:

```ts
import sqlite3 from "sqlite3";
import { reylo } from "reylo/adapters/sqlite3";
import getUser from "./get_user.sql";

const db = reylo(new sqlite3.Database("app.db"));

const user = await db.run(getUser, { id: 1 });
```

**sqlite**:

```ts
import { open } from "sqlite";
import sqlite3 from "sqlite3";
import { reylo } from "reylo/adapters/sqlite";
import getUser from "./get_user.sql";

const db = reylo(await open({ filename: "app.db", driver: sqlite3.Database }));

const user = await db.run(getUser, { id: 1 });
```

**Drizzle**:

```ts
import { drizzle } from "drizzle-orm/better-sqlite3";
import { reylo } from "reylo/adapters/better-sqlite3";
import getUser from "./get_user.sql";

// the entry point of the driver under Drizzle: here, better-sqlite3
const db = reylo(drizzle("app.db"));

const user = db.run(getUser, { id: 1 });
```

**Knex**:

```ts
import knex from "knex";
import { reylo } from "reylo/adapters/knex";
import getUser from "./get_user.sql";

const db = reylo(knex({ client: "better-sqlite3", connection: { filename: "app.db" } }));

const user = await db.run(getUser, { id: 1 });
```

**Effect**:

```ts
import { Effect } from "effect";
import { SqliteClient } from "@effect/sql-sqlite-node";
import { effect } from "reylo/effect";
import getUser from "./get_user.sql";

const db = SqliteClient.layer({ filename: "app.db" });

const program = Effect.gen(function* () {
  const user = yield* effect(getUser, { id: 1 });
});

await Effect.runPromise(program.pipe(Effect.provide(db)));
```

## ClickHouse

```ts
import { createClient } from "@clickhouse/client";
import { reylo } from "reylo/adapters/clickhouse";
import getUser from "./get_user.sql";

const db = reylo(createClient({ url: process.env.CLICKHOUSE_URL }));

const user = await db.run(getUser, { id: 1 });
```

The `@clickhouse/client-web` client takes the same queries ([ClickHouse](https://reylo.dev/docs/clickhouse#client)).

## SQL Server

**mssql**:

```ts
import sql from "mssql";
import { reylo } from "reylo/adapters/mssql";
import getUser from "./get_user.sql";

const pool = await new sql.ConnectionPool({
  server: "localhost",
  database: "app",
  user: "reylo",
  password: process.env.DB_PASSWORD,
  // decimals as their exact text (SQL Server page)
  options: { decimalAsString: true },
}).connect();
const db = reylo(pool);

const user = await db.run(getUser, { id: 1 });
```

SQL Server support is in preview ([SQL Server](https://reylo.dev/docs/sqlserver#driver)).

## Your driver's transactions

To run queries in a transaction your driver opened, wrap the client it gives you:

```ts
import postgres from "postgres";
import { reylo } from "reylo/adapters/postgres";
import createUser from "./create_user.sql";

const sql = postgres(process.env.DATABASE_URL!);

await sql.begin(async (client) => {
  const tx = reylo(client);
  await tx.run(createUser, { name: "Ada" });
});
```

With [`.transaction()`](https://reylo.dev/docs/typescript/api#transactions), Reylo waits for every call before ending, and stops after a MySQL deadlock. If you manage the transaction yourself, do the same:

- Await every Reylo call before beginning, committing, or rolling back on that connection, or releasing it. For concurrent calls, use `Promise.allSettled()` instead of `Promise.all()`. If one rejects early, unfinished calls or nested transactions can run after rollback and commit.
- On `pg`, wait before `ROLLBACK AND CHAIN` or a single `ROLLBACK; BEGIN` too. Reylo can’t tell that the next transaction has started.
- Calling `release()` on a borrowed connection waits for the Reylo calls still running on it. To drop the connection at once, call `client.release(true)` on `pg`, or `connection.destroy()` on `mysql2` and `mariadb`.
- On MySQL, await each call in turn and throw if `.try()` returns a deadlock. The server has already rolled back the transaction, so concurrent or later calls commit on their own.
