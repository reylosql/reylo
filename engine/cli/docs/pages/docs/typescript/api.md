# API

> Run imported SQL files in TypeScript with driver bindings, transactions, streaming, typed error handling, batches, and live queries.

Write a query in a `.sql` file, import it, and run it with your database driver. The query is your database's own SQL: any function, operator or syntax it supports works.

`main.ts`:

```ts
import postgres from "postgres";
import getUser from "./get_user.sql";

const db = postgres(process.env.DATABASE_URL!);
const user = await getUser.run(db, { id: 1 });
```

`get_user.sql`:

```sql
select id, name, email from users where id = :id::int
```

Pass your database client as the first argument of `.run()`. It takes a pool, a client, a connection or a [transaction](https://reylo.dev/docs/typescript/api#run) from any [supported driver](https://reylo.dev/docs/typescript/api#run).

## `.sql`

To get the compiled query, with your database's own placeholders:

```ts
import getUser from "./get_user.sql";

getUser.sql; // "select id, name, email from users where id = $1::int"
```

To get the file's contents as written, before Reylo compiles its [parameters](https://reylo.dev/docs/typescript/inference#named-parameters), use `.raw`. Its path in your project is `.source`, for your [logs and traces](https://reylo.dev/docs/typescript/observability).

## `.run()`

To run a query, pass your database client and the query's parameters to `.run()`:

```ts
import postgres from "postgres";
import getUser from "./get_user.sql";

const db = postgres(process.env.DATABASE_URL!);

const user = await getUser.run(db, { id: 1 });
//    ^? const user: {
//           id: Id<number, "public.users.id">;
//           name: string;
//           email: string | null;
//       } | null
```

The example above is showing usage with the postgres.js driver, but the `.run()` method accepts connections from all major drivers across the supported dialects. When the database refuses a query, `.run()` throws the driver's error unchanged; [`.try()`](https://reylo.dev/docs/typescript/api#try) returns `{ error }` with uniform fields.

### Postgres

**pg**:

```ts
import pg from "pg";
import getUser from "./get_user.sql";

const db = new pg.Pool({ connectionString: process.env.DATABASE_URL! });

const user = await getUser.run(db, { id: 1 });
```

`postgres.js`:

```ts
import postgres from "postgres";
import getUser from "./get_user.sql";

const db = postgres(process.env.DATABASE_URL!);

const user = await getUser.run(db, { id: 1 });
```

`Bun.sql`:

```ts
import { SQL } from "bun";
import getUser from "./get_user.sql";

const db = new SQL(process.env.DATABASE_URL!);

const user = await getUser.run(db, { id: 1 });
```

**PGlite**:

```ts
import { PGlite } from "@electric-sql/pglite";
import getUser from "./get_user.sql";

const db = new PGlite("./pgdata");

const user = await getUser.run(db, { id: 1 });
```

**Neon**:

```ts
import { neon } from "@neondatabase/serverless";
import getUser from "./get_user.sql";

// a query over HTTP
const db = neon(process.env.DATABASE_URL!);
const user = await getUser.run(db, { id: 1 });
```

**pg-promise**:

```ts
import pgPromise from "pg-promise";
import getUser from "./get_user.sql";

const pgp = pgPromise();
const db = pgp(process.env.DATABASE_URL!);

const user = await getUser.run(db, { id: 1 });
```

**Slonik**:

```ts
import { createPool } from "slonik";
import getUser from "./get_user.sql";

const db = await createPool(process.env.DATABASE_URL!);

const user = await getUser.run(db, { id: 1 });
```

**@vercel/postgres**:

```ts
// deprecated on npm; type-checked against Reylo, not run in its tests
import { sql } from "@vercel/postgres";
import getUser from "./get_user.sql";

const user = await getUser.run(sql, { id: 1 });
```

**Drizzle Postgres**:

```ts
import { Pool } from "drizzle-orm/postgres/client";
import getUser from "./get_user.sql";

const db = new Pool({ url: process.env.DATABASE_URL! });

const user = await getUser.run(db, { id: 1 });
```

**Drizzle**:

```ts
import { drizzle } from "drizzle-orm/node-postgres";
import getUser from "./get_user.sql";

const db = drizzle(process.env.DATABASE_URL!);

const user = await getUser.run(db, { id: 1 });
```

**Knex**:

```ts
import knex from "knex";
import getUser from "./get_user.sql";

const db = knex({ client: "pg", connection: process.env.DATABASE_URL! });

const user = await getUser.run(db, { id: 1 });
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

### MySQL

**mysql2**:

```ts
import mysql from "mysql2/promise";
import getUser from "./get_user.sql";

const db = mysql.createPool(process.env.DATABASE_URL!);

const user = await getUser.run(db, { id: 1 });
```

**mariadb**:

```ts
// mariadb takes only a mariadb:// URL, which Reylo reads as MySQL
import mariadb from "mariadb";
import getUser from "./get_user.sql";

const db = mariadb.createPool(process.env.DATABASE_URL!);

const user = await getUser.run(db, { id: 1 });
```

**PlanetScale**:

```ts
import { connect } from "@planetscale/database";
import getUser from "./get_user.sql";

const db = connect({ url: process.env.DATABASE_URL! });

const user = await getUser.run(db, { id: 1 });
```

`Bun.sql`:

```ts
import { SQL } from "bun";
import getUser from "./get_user.sql";

const db = new SQL(process.env.DATABASE_URL!);

const user = await getUser.run(db, { id: 1 });
```

**Drizzle**:

```ts
import { drizzle } from "drizzle-orm/mysql2";
import getUser from "./get_user.sql";

const db = drizzle(process.env.DATABASE_URL!);

const user = await getUser.run(db, { id: 1 });
```

**Knex**:

```ts
import knex from "knex";
import getUser from "./get_user.sql";

const db = knex({ client: "mysql2", connection: process.env.DATABASE_URL! });

const user = await getUser.run(db, { id: 1 });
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

### SQLite

**better-sqlite3**:

```ts
import Database from "better-sqlite3";
import getUser from "./get_user.sql";

const db = new Database("app.db");

const user = await getUser.run(db, { id: 1 });
```

**node:sqlite**:

```ts
import { DatabaseSync } from "node:sqlite";
import getUser from "./get_user.sql";

const db = new DatabaseSync("app.db");

const user = await getUser.run(db, { id: 1 });
```

**bun:sqlite**:

```ts
import { Database } from "bun:sqlite";
import getUser from "./get_user.sql";

const db = new Database("app.db");

const user = await getUser.run(db, { id: 1 });
```

`Bun.sql`:

```ts
import { SQL } from "bun";
import getUser from "./get_user.sql";

const db = new SQL({ adapter: "sqlite", filename: "app.db" });

const user = await getUser.run(db, { id: 1 });
```

**libSQL**:

```ts
import { createClient } from "@libsql/client";
import getUser from "./get_user.sql";

const db = createClient({ url: "file:app.db" });

const user = await getUser.run(db, { id: 1 });
```

**Turso engine**:

```ts
import { connect } from "@tursodatabase/database";
import getUser from "./get_user.sql";

const db = await connect("app.db");

const user = await getUser.run(db, { id: 1 });
```

**SQLite Wasm**:

```ts
import sqlite3InitModule from "@sqlite.org/sqlite-wasm";
import getUser from "./get_user.sql";

const sqlite3 = await sqlite3InitModule();
const db = new sqlite3.oo1.OpfsDb("/app.db");

const user = await getUser.run(db, { id: 1 });
```

**Cloudflare D1**:

```ts
import type { D1Database } from "@cloudflare/workers-types";
import getUser from "./get_user.sql";

export default {
  async fetch(request: Request, env: { DB: D1Database }) {
    const user = await getUser.run(env.DB, { id: 1 });
    return Response.json(user);
  },
};
```

**Durable Objects**:

```ts
import { DurableObject } from "cloudflare:workers";
import getUser from "./get_user.sql";

export class Board extends DurableObject {
  user(id: number) {
    return getUser.runSync(this.ctx.storage.sql, { id });
  }
}
```

**sqlite3**:

```ts
import { promisify } from "node:util";
import sqlite3 from "sqlite3";
import getUser from "./get_user.sql";

const db = new sqlite3.Database("app.db");

const user = await getUser.run(db, { id: 1 });
```

**sqlite**:

```ts
import { open } from "sqlite";
import sqlite3 from "sqlite3";
import getUser from "./get_user.sql";

const db = await open({ filename: "app.db", driver: sqlite3.Database });

const user = await getUser.run(db, { id: 1 });
```

**Drizzle**:

```ts
import { drizzle } from "drizzle-orm/better-sqlite3";
import getUser from "./get_user.sql";

const db = drizzle("app.db");

const user = await getUser.run(db, { id: 1 });
```

**Knex**:

```ts
import knex from "knex";
import getUser from "./get_user.sql";

const db = knex({ client: "better-sqlite3", connection: { filename: "app.db" } });

const user = await getUser.run(db, { id: 1 });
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

### ClickHouse

```ts
import { createClient } from "@clickhouse/client";
import createUser from "./create_user.sql";
import getUser from "./get_user.sql";

const db = createClient({ url: process.env.CLICKHOUSE_URL });

const user = await getUser.run(db, { id: 1 });

// ClickHouse has no transactions: each query is its own
await createUser.run(db, { id: 2, name: "Ada" });
```

The web client, `@clickhouse/client-web`, takes the same queries ([ClickHouse](https://reylo.dev/docs/clickhouse#client)).

### SQL Server

**mssql**:

```ts
import sql from "mssql";
import getUser from "./get_user.sql";

const db = await new sql.ConnectionPool({
  server: "localhost",
  database: "app",
  user: "reylo",
  password: process.env.DB_PASSWORD,
  // decimals as their exact text (SQL Server page)
  options: { decimalAsString: true },
}).connect();

const user = await getUser.run(db, { id: 1 });
```

SQL Server support is in preview ([SQL Server](https://reylo.dev/docs/sqlserver#driver)).

### Affected rows

A write returns only what its query asks for, never a row count. To see whether it matched a row, return its key:

Postgres:

```sql
update posts set title = :title where id = :id
returning id
```

```ts
// Params
{ title: string; id: Id<number, "public.posts.id"> }
// Returns
{ id: Id<number, "public.posts.id"> } | null
```

SQLite:

```sql
update posts set title = :title where id = :id
returning id
```

```ts
// Params
{ title: string; id: number }
// Returns
{ id: number } | null
```

SQL Server:

```sql
update posts set title = @title
output inserted.id
where id = @id
```

```ts
// Params
{ title: string; id: number }
// Returns
{ id: number } | null
```

To count many rows, count them in the query:

Postgres:

```sql
with unpublished as (
  update posts set published_at = null where user_id = :user_id
  returning id
)
select count(*) from unpublished
```

```ts
// Params
{ user_id: number }
// Returns
bigint
```

SQLite:

```sql
-- SQLite allows no write inside a with, so read the array's length
update posts set published_at = null where user_id = :user_id
returning id
```

```ts
// Params
{ user_id: number }
// Returns
{ id: number }[]
```

SQL Server:

```sql
update posts set published_at = null where user_id = @user_id;

select rowcount_big()
```

```ts
// Params
{ user_id: number }
// Returns
bigint
```

MySQL has no `returning`. Run this straight after the write, in the same [transaction](https://reylo.dev/docs/typescript/api#transactions):

MySQL:

```sql
select row_count()
```

```ts
// Params
void
// Returns
bigint
```

With `mysql2`, an update counts every row it matched, including rows it left unchanged.

### Transactions

Pass a transaction's client to `.run()`, as you pass the client:

**Postgres**

**pg**:

```ts
import pg from "pg";
import createUser from "./create_user.sql";

const db = new pg.Pool({ connectionString: process.env.DATABASE_URL! });

// two inserts in one transaction: both land, or neither
const client = await db.connect();
try {
  await client.query("begin");
  await createUser.run(client, { name: "Ada" });
  await createUser.run(client, { name: "Grace" });
  await client.query("commit");
} catch (error) {
  await client.query("rollback");
  throw error;
} finally {
  client.release();
}
```

`postgres.js`:

```ts
import postgres from "postgres";
import createUser from "./create_user.sql";

const db = postgres(process.env.DATABASE_URL!);

// two inserts in one transaction: both land, or neither
await db.begin(async (tx) => {
  await createUser.run(tx, { name: "Ada" });
  await createUser.run(tx, { name: "Grace" });
});
```

`Bun.sql`:

```ts
import { SQL } from "bun";
import createUser from "./create_user.sql";

const db = new SQL(process.env.DATABASE_URL!);

// two inserts in one transaction: both land, or neither
await db.begin(async (tx) => {
  await createUser.run(tx, { name: "Ada" });
  await createUser.run(tx, { name: "Grace" });
});
```

**PGlite**:

```ts
import { PGlite } from "@electric-sql/pglite";
import createUser from "./create_user.sql";

const db = new PGlite("./pgdata");

// two inserts in one transaction: both land, or neither
await db.transaction(async (tx) => {
  await createUser.run(tx, { name: "Ada" });
  await createUser.run(tx, { name: "Grace" });
});
```

**Neon**:

```ts
import { Pool } from "@neondatabase/serverless";
import createUser from "./create_user.sql";

// a transaction takes a Pool, over a WebSocket: both inserts land, or neither
const pool = new Pool({ connectionString: process.env.DATABASE_URL! });
const client = await pool.connect();
try {
  await client.query("begin");
  await createUser.run(client, { name: "Ada" });
  await createUser.run(client, { name: "Grace" });
  await client.query("commit");
} catch (error) {
  await client.query("rollback");
  throw error;
} finally {
  client.release();
}
```

**pg-promise**:

```ts
import pgPromise from "pg-promise";
import createUser from "./create_user.sql";

const pgp = pgPromise();
const db = pgp(process.env.DATABASE_URL!);

// two inserts in one transaction: both land, or neither
await db.tx(async (tx) => {
  await createUser.run(tx, { name: "Ada" });
  await createUser.run(tx, { name: "Grace" });
});
```

**Slonik**:

```ts
import { createPool } from "slonik";
import createUser from "./create_user.sql";

const db = await createPool(process.env.DATABASE_URL!);

// two inserts in one transaction: both land, or neither
await db.transaction(async (tx) => {
  await createUser.run(tx, { name: "Ada" });
  await createUser.run(tx, { name: "Grace" });
});
```

**@vercel/postgres**:

```ts
// deprecated on npm; type-checked against Reylo, not run in its tests
import { sql } from "@vercel/postgres";
import createUser from "./create_user.sql";

// two inserts in one transaction: both land, or neither
const client = await sql.connect();
try {
  await client.query("begin");
  await createUser.run(client, { name: "Ada" });
  await createUser.run(client, { name: "Grace" });
  await client.query("commit");
} catch (error) {
  await client.query("rollback");
  throw error;
} finally {
  client.release();
}
```

**Drizzle Postgres**:

```ts
import { Pool } from "drizzle-orm/postgres/client";
import createUser from "./create_user.sql";

const db = new Pool({ url: process.env.DATABASE_URL! });

// two inserts in one transaction: both land, or neither
await db.transaction(async (tx) => {
  await createUser.run(tx, { name: "Ada" });
  await createUser.run(tx, { name: "Grace" });
});
```

**Drizzle**:

```ts
import { drizzle } from "drizzle-orm/node-postgres";
import createUser from "./create_user.sql";

const db = drizzle(process.env.DATABASE_URL!);

// two inserts in one transaction: both land, or neither
await db.transaction(async (tx) => {
  await createUser.run(tx, { name: "Ada" });
  await createUser.run(tx, { name: "Grace" });
});
```

**Knex**:

```ts
import knex from "knex";
import createUser from "./create_user.sql";

const db = knex({ client: "pg", connection: process.env.DATABASE_URL! });

// two inserts in one transaction: both land, or neither
await db.transaction(async (trx) => {
  await createUser.run(trx, { name: "Ada" });
  await createUser.run(trx, { name: "Grace" });
});
```

**Effect**:

```ts
import { Effect, Redacted } from "effect";
import { PgClient } from "@effect/sql-pg";
import { SqlClient } from "effect/sql";
import { effect } from "reylo/effect";
import createUser from "./create_user.sql";

const db = PgClient.layer({ url: Redacted.make(process.env.DATABASE_URL!) });

// two inserts in one transaction: both land, or neither
const program = Effect.gen(function* () {
  const sql = yield* SqlClient.SqlClient;
  yield* sql.withTransaction(
    Effect.gen(function* () {
      yield* effect(createUser, { name: "Ada" });
      yield* effect(createUser, { name: "Grace" });
    }),
  );
});

await Effect.runPromise(program.pipe(Effect.provide(db)));
```

**MySQL**

**mysql2**:

```ts
import mysql from "mysql2/promise";
import createUser from "./create_user.sql";

const db = mysql.createPool(process.env.DATABASE_URL!);

// two inserts in one transaction: both land, or neither
const conn = await db.getConnection();
try {
  await conn.beginTransaction();
  await createUser.run(conn, { name: "Ada" });
  await createUser.run(conn, { name: "Grace" });
  await conn.commit();
} catch (error) {
  await conn.rollback();
  throw error;
} finally {
  conn.release();
}
```

**mariadb**:

```ts
// mariadb takes only a mariadb:// URL, which Reylo reads as MySQL
import mariadb from "mariadb";
import createUser from "./create_user.sql";

const db = mariadb.createPool(process.env.DATABASE_URL!);

// two inserts in one transaction: both land, or neither
const conn = await db.getConnection();
try {
  await conn.beginTransaction();
  await createUser.run(conn, { name: "Ada" });
  await createUser.run(conn, { name: "Grace" });
  await conn.commit();
} catch (error) {
  await conn.rollback();
  throw error;
} finally {
  conn.release();
}
```

**PlanetScale**:

```ts
import { connect } from "@planetscale/database";
import createUser from "./create_user.sql";

const db = connect({ url: process.env.DATABASE_URL! });

// two inserts in one transaction: both land, or neither
await db.transaction(async (tx) => {
  await createUser.run(tx, { name: "Ada" });
  await createUser.run(tx, { name: "Grace" });
});
```

`Bun.sql`:

```ts
import { SQL } from "bun";
import createUser from "./create_user.sql";

const db = new SQL(process.env.DATABASE_URL!);

// two inserts in one transaction: both land, or neither
await db.begin(async (tx) => {
  await createUser.run(tx, { name: "Ada" });
  await createUser.run(tx, { name: "Grace" });
});
```

**Drizzle**:

```ts
import { drizzle } from "drizzle-orm/mysql2";
import createUser from "./create_user.sql";

const db = drizzle(process.env.DATABASE_URL!);

// two inserts in one transaction: both land, or neither
await db.transaction(async (tx) => {
  await createUser.run(tx, { name: "Ada" });
  await createUser.run(tx, { name: "Grace" });
});
```

**Knex**:

```ts
import knex from "knex";
import createUser from "./create_user.sql";

const db = knex({ client: "mysql2", connection: process.env.DATABASE_URL! });

// two inserts in one transaction: both land, or neither
await db.transaction(async (trx) => {
  await createUser.run(trx, { name: "Ada" });
  await createUser.run(trx, { name: "Grace" });
});
```

**Effect**:

```ts
import { Effect, Redacted } from "effect";
import { MysqlClient } from "@effect/sql-mysql2";
import { SqlClient } from "effect/sql";
import { effect } from "reylo/effect";
import createUser from "./create_user.sql";

const db = MysqlClient.layer({ url: Redacted.make(process.env.DATABASE_URL!) });

// two inserts in one transaction: both land, or neither
const program = Effect.gen(function* () {
  const sql = yield* SqlClient.SqlClient;
  yield* sql.withTransaction(
    Effect.gen(function* () {
      yield* effect(createUser, { name: "Ada" });
      yield* effect(createUser, { name: "Grace" });
    }),
  );
});

await Effect.runPromise(program.pipe(Effect.provide(db)));
```

**SQLite**

**better-sqlite3**:

```ts
import Database from "better-sqlite3";
import createUser from "./create_user.sql";

const db = new Database("app.db");

// two inserts in one transaction: both land, or neither
// the function must not await, so it runs .runSync()
db.transaction(() => {
  createUser.runSync(db, { name: "Ada" });
  createUser.runSync(db, { name: "Grace" });
})();
```

**node:sqlite**:

```ts
import { DatabaseSync } from "node:sqlite";
import createUser from "./create_user.sql";

const db = new DatabaseSync("app.db");

// two inserts in one transaction: both land, or neither
db.exec("begin");
try {
  createUser.runSync(db, { name: "Ada" });
  createUser.runSync(db, { name: "Grace" });
  db.exec("commit");
} catch (error) {
  db.exec("rollback");
  throw error;
}
```

**bun:sqlite**:

```ts
import { Database } from "bun:sqlite";
import createUser from "./create_user.sql";

const db = new Database("app.db");

// two inserts in one transaction: both land, or neither
// the function must not await, so it runs .runSync()
db.transaction(() => {
  createUser.runSync(db, { name: "Ada" });
  createUser.runSync(db, { name: "Grace" });
})();
```

`Bun.sql`:

```ts
import { SQL } from "bun";
import createUser from "./create_user.sql";

const db = new SQL({ adapter: "sqlite", filename: "app.db" });

// two inserts in one transaction: both land, or neither
await db.begin(async (tx) => {
  await createUser.run(tx, { name: "Ada" });
  await createUser.run(tx, { name: "Grace" });
});
```

**libSQL**:

```ts
import { createClient } from "@libsql/client";
import createUser from "./create_user.sql";

const db = createClient({ url: "file:app.db" });

// two inserts in one transaction: both land, or neither
const tx = await db.transaction("write");
try {
  await createUser.run(tx, { name: "Ada" });
  await createUser.run(tx, { name: "Grace" });
  await tx.commit();
} finally {
  tx.close();
}
```

**Turso engine**:

```ts
import { connect } from "@tursodatabase/database";
import createUser from "./create_user.sql";

const db = await connect("app.db");

// two inserts in one transaction: both land, or neither
await db.transactionAsync(async (tx) => {
  await createUser.run(tx, { name: "Ada" });
  await createUser.run(tx, { name: "Grace" });
})();
```

**SQLite Wasm**:

```ts
import sqlite3InitModule from "@sqlite.org/sqlite-wasm";
import createUser from "./create_user.sql";

const sqlite3 = await sqlite3InitModule();
const db = new sqlite3.oo1.OpfsDb("/app.db");

// two inserts in one transaction: both land, or neither
// the function must not await, so it runs .runSync()
db.transaction(() => {
  createUser.runSync(db, { name: "Ada" });
  createUser.runSync(db, { name: "Grace" });
});
```

**Durable Objects**:

```ts
import { DurableObject } from "cloudflare:workers";
import createUser from "./create_user.sql";

export class Board extends DurableObject {
  // two inserts in one transaction: both land, or neither
  addPair() {
    const sql = this.ctx.storage.sql;
    this.ctx.storage.transactionSync(() => {
      createUser.runSync(sql, { name: "Ada" });
      createUser.runSync(sql, { name: "Grace" });
    });
  }
}
```

**sqlite3**:

```ts
import { promisify } from "node:util";
import sqlite3 from "sqlite3";
import createUser from "./create_user.sql";

const db = new sqlite3.Database("app.db");

// two inserts in one transaction: both land, or neither
const exec = promisify(db.exec.bind(db));
await exec("begin");
try {
  await createUser.run(db, { name: "Ada" });
  await createUser.run(db, { name: "Grace" });
  await exec("commit");
} catch (error) {
  await exec("rollback");
  throw error;
}
```

**sqlite**:

```ts
import { open } from "sqlite";
import sqlite3 from "sqlite3";
import createUser from "./create_user.sql";

const db = await open({ filename: "app.db", driver: sqlite3.Database });

// two inserts in one transaction: both land, or neither
await db.exec("begin");
try {
  await createUser.run(db, { name: "Ada" });
  await createUser.run(db, { name: "Grace" });
  await db.exec("commit");
} catch (error) {
  await db.exec("rollback");
  throw error;
}
```

**Drizzle**:

```ts
import { drizzle } from "drizzle-orm/better-sqlite3";
import createUser from "./create_user.sql";

const db = drizzle("app.db");

// two inserts in one transaction: both land, or neither
db.transaction((tx) => {
  createUser.runSync(tx, { name: "Ada" });
  createUser.runSync(tx, { name: "Grace" });
});
```

**Knex**:

```ts
import knex from "knex";
import createUser from "./create_user.sql";

const db = knex({ client: "better-sqlite3", connection: { filename: "app.db" } });

// two inserts in one transaction: both land, or neither
await db.transaction(async (trx) => {
  await createUser.run(trx, { name: "Ada" });
  await createUser.run(trx, { name: "Grace" });
});
```

**Effect**:

```ts
import { Effect } from "effect";
import { SqliteClient } from "@effect/sql-sqlite-node";
import { SqlClient } from "effect/sql";
import { effect } from "reylo/effect";
import createUser from "./create_user.sql";

const db = SqliteClient.layer({ filename: "app.db" });

// two inserts in one transaction: both land, or neither
const program = Effect.gen(function* () {
  const sql = yield* SqlClient.SqlClient;
  yield* sql.withTransaction(
    Effect.gen(function* () {
      yield* effect(createUser, { name: "Ada" });
      yield* effect(createUser, { name: "Grace" });
    }),
  );
});

await Effect.runPromise(program.pipe(Effect.provide(db)));
```

**SQL Server**

**mssql**:

```ts
import sql from "mssql";
import createUser from "./create_user.sql";

const db = await new sql.ConnectionPool({
  server: "localhost",
  database: "app",
  user: "reylo",
  password: process.env.DB_PASSWORD,
  // decimals as their exact text (SQL Server page)
  options: { decimalAsString: true },
}).connect();

// two inserts in one transaction: both land, or neither
const tx = new sql.Transaction(db);
await tx.begin();
try {
  await createUser.run(tx, { name: "Ada", email: "ada@example.com" });
  await createUser.run(tx, { name: "Grace", email: "grace@example.com" });
} catch (error) {
  // SQL Server may have rolled it back already
  await tx.rollback().catch(() => {});
  throw error;
}
await tx.commit();
```

On Postgres, an error aborts its transaction. Pass `{ savepoint: true }` to run a query in a savepoint instead. When the query fails, Reylo rolls back to the savepoint and the transaction carries on:

```ts
import postgres from "postgres";
import createUser from "./create_user.sql";

const db = postgres(process.env.DATABASE_URL!);

await db.begin(async (tx) => {
  const ada = await createUser.try(tx, { name: "Ada" }, { savepoint: true });
  await createUser.run(tx, { name: "Grace" }); // runs even when Ada's insert failed
});
```

It takes a transaction's client: a pool is refused.

### Cancellation (preview)

Pass `{ signal }` as the third argument to `.run()` or `.try()` to cancel a query or set a timeout:

```ts
import getUser from "./get_user.sql";
import listPosts from "./list_posts.sql";

const controller = new AbortController();
const user = await getUser.run(db, { id: 1 }, { signal: controller.signal });

// a query with no parameters takes {} (or undefined) before the options
const posts = await listPosts.run(db, {}, { signal: AbortSignal.timeout(5000) });
```

How cancellation behaves:

- If the signal is already aborted, `.run()` rejects with `signal.reason` without contacting the database.
- Mid-statement cancellation depends on your driver. See the driver notes for [Postgres](https://reylo.dev/docs/postgres#drivers), [MySQL](https://reylo.dev/docs/mysql#drivers), [SQLite](https://reylo.dev/docs/sqlite#drivers), [ClickHouse](https://reylo.dev/docs/clickhouse#client) and [SQL Server](https://reylo.dev/docs/sqlserver#driver).
- A cancelled call rejects with `signal.reason` and removes its listener, so one signal can serve many calls. Inside a transaction, a cancelled query fails the transaction like any error.
- You can't pass a signal to `.runSync()`, `.trySync()` or `.bindClient()`. Passing a bare `AbortSignal`, an unknown option or `signal` inside the parameters object rejects with a `TypeError`.

## `stream()`

To stream rows from a Postgres cursor, install `pg-cursor` alongside `pg`:

```ts
import pg from "pg";
import { stream } from "reylo";
import userPosts from "./user_posts.sql";

const pool = new pg.Pool({ connectionString: process.env.DATABASE_URL! });
for await (const post of stream(pool, userPosts, { user_id: 1 })) {
  console.log(post);
}
```

Reylo fetches 128 rows first, then aims for 4 MiB per page. To set a fixed page size or a timeout, pass options after the parameters:

```ts
import pg from "pg";
import { stream } from "reylo";
import userPosts from "./user_posts.sql";

const pool = new pg.Pool({ connectionString: process.env.DATABASE_URL! });
const params = { user_id: 1 };
const options = { pageSize: 512, signal: AbortSignal.timeout(5000) };
for await (const post of stream(pool, userPosts, params, options)) {
  console.log(post);
}
```

Each cursor holds a pool connection until it closes. Don't wait for another query on an exhausted pool inside the loop.

- Use a read-only query with `many` cardinality and built-in Postgres column types. Reylo rejects unsupported queries rather than buffering the result.
- For a query without parameters, use `stream(pool, query)` or `stream(pool, query, options)`.
- Leave `pg-cursor` external when bundling. Use a pool without pipelining or `query_timeout`.
- A page holds 1 to 8192 rows. Reylo requests the next page only after you consume the current one.
- A `break` or `throw` closes the cursor. Aborting rejects with `signal.reason` and discards the connection if the cursor is still open. A signal requires a server that supports `client_connection_check_interval`.

## `.runSync()`

For databases that support synchronous operations, you can use `.runSync()`.

```ts
import Database from "better-sqlite3";
import getUser from "./get_user.sql";

const db = new Database("app.db");
const user = getUser.runSync(db, { id: 1 });
//    ^? const user: {
//           id: number;
//           name: string;
//           email: string | null;
//       } | null
```

It works on these drivers:

> **Supported drivers.** - `better-sqlite3`
> - `node:sqlite`
> - `bun:sqlite`
> - the `Database` of `@tursodatabase/database/compat`
> - an `oo1` database of `@sqlite.org/sqlite-wasm`
> - the `Database` of `sql.js`
> - a Durable Object's `ctx.storage.sql`

## `.try()`

To get your database's errors as values, use `.try()`. It returns `{ value }`, or `{ error }` when the database refuses the query:

**main.ts (Postgres)**:

```ts
import createUser from "./create_user.sql";

const result = await createUser.try(db, {
  name: "Ada",
  email: "ada@example.com",
});
if (result.error?.code === "23505") {
  result.error.constraint;
  //           ^? constraint: "users_email_key" | "users_pkey" | undefined
}
```

**main.ts (MySQL)**:

```ts
import createUser from "./create_user.sql";

const result = await createUser.try(db, {
  name: "Ada",
  email: "ada@example.com",
});
if (result.error?.errno === 1062) {
  result.error.key;
  //           ^? key: "users.PRIMARY" | "users.email" | undefined
}
```

**main.ts (SQLite)**:

```ts
import createUser from "./create_user.sql";

const result = await createUser.try(db, {
  name: "Ada",
  email: "ada@example.com",
});
if (result.error?.code === "SQLITE_CONSTRAINT_UNIQUE") {
  result.error.columns;
  //           ^? columns: readonly ["email"] | undefined
}
```

**main.ts (ClickHouse)**:

```ts
import createUser from "./create_user.sql";

const result = await createUser.try(db, {
  id: 1,
  name: "Ada",
});
// the table has too many parts to merge: wait, then insert again
if (result.error?.number === 252) {
  result.error.message;
  //           ^? message: string
}
```

**main.ts (SQL Server)**:

```ts
import createUser from "./create_user.sql";

const result = await createUser.try(db, {
  name: "Ada",
  email: "ada@example.com",
});
if (result.error?.number === 2627) {
  result.error.constraint;
  //           ^? constraint: string | undefined
}
```

**create_user.sql (Postgres)**:

```sql
insert into users (name, email) values (:name, :email)
```

**create_user.sql (MySQL)**:

```sql
insert into users (name, email) values (:name, :email)
```

**create_user.sql (SQLite)**:

```sql
insert into users (name, email) values (:name, :email)
```

**create_user.sql (ClickHouse)**:

```sql
INSERT INTO users (id, name, email)
VALUES ({id:UInt32}, {name:String}, {email:Nullable(String)})
```

**create_user.sql (SQL Server)**:

```sql
insert into users (name, email) values (@name, @email)
```

Each error carries the code its database sent, and the fields its database names:

| Database | Its code | What else it names |
| --- | --- | --- |
| Postgres | `code`, the SQLSTATE | `constraint`, `table`, `column`, `schema`, `detail`, `hint`, `position` |
| MySQL | `errno`, the error's number, and `sqlState` | `key`, `constraint`, `table`, `column` |
| SQLite | `code`, the result code's name, and `errcode` | `table`, `columns`, `constraint` |
| ClickHouse | `number`, the error's number | |
| SQL Server | `number`, the error's number | `constraint`, `table`, `column` |

To name an error, as in a log, import its database's list of names:

```ts
import { postgresErrors } from "reylo";
import createUser from "./create_user.sql";

const result = await createUser.try(db, { name: "Ada", email: "ada@example.com" });
if (result.error) console.error(postgresErrors[result.error.code]); // "unique_violation"
```

The lists are `postgresErrors`, `mysqlErrors`, and `clickhouseErrors`. A bundle holds a list only where the app imports it.

Reylo also narrows each error to the names it can carry. A unique violation names one of the unique keys of the tables the query writes. A trigger or function of your own turns this off. Your database's page lists what it narrows.

- Each driver's error is read into the same fields, and the driver's own error is the `cause`. Any other error, such as a refused connection, still throws.
- A cancelled query rejects with `signal.reason` instead of returning `{ error }`, even when the database reports a cancel error. Any other database error from the query still comes back as `{ error }`.
- The file exports the error's type as `QueryError`. On a synchronous SQLite driver, `.trySync()` returns the result itself.
- On Postgres, any error aborts its transaction, even one `.try()` returned. Every later statement in it fails, and the transaction rolls back. MySQL, SQLite, and SQL Server keep it open after most errors. On Postgres, [`{ savepoint: true }`](https://reylo.dev/docs/typescript/api#transactions) lets a transaction carry on after one.

## `.readOnly`

To tell whether a query only reads, read `.readOnly`:

```ts
import getUser from "./get_user.sql";

getUser.readOnly;
//      ^? Postgres: Query<{ id: number; }, { id: Id<number, "public.users.id">; name: string; email: string | null; }, "maybeOne", "postgres", QueryError>.readOnly: boolean
//         MySQL: Query<{ id: number; }, { id: number; name: string; email: string | null; }, "maybeOne", "mysql", QueryError>.readOnly: boolean
//         SQLite: Query<{ id: number; }, { id: number; name: string; email: string | null; }, "maybeOne", "sqlite", QueryError>.readOnly: boolean
//         SQL Server: Query<{ id: number; }, { id: number; name: string; email: string | null; }, "maybeOne", "sqlserver", Readonly<SqlserverErrorFields>>.readOnly: boolean
```

It is `true` only when the query can't write or have side effects, so it's safe to retry after a lost connection. It is `false` whenever Reylo can't tell, or for:

- Writes (including after `with`, in `into`, or through a view, policy, or function), row locks, and session changes (`set`, user variables, `set_config`, or named and advisory locks).
- Queries that reach outside the database (linked servers, files, or remote hosts) or run code Reylo can't read.

On Postgres, a function from you or an extension counts by its declared volatility (`volatile` by default). On MySQL, a query that calls a stored function is always `false`. On SQL Server, a query that reads tables is `false` for a login without `VIEW DEFINITION`.

When `.extend()` adds a filter or sort to the SQL, `.readOnly` is `false`. Reylo hasn't analyzed that SQL. Paging and counting keep the statement's own flag. A count drops sorts, so only a filter makes its `.readOnly` `false`.

## `.bindClient()`

To bind the query to a client, call `.bindClient()`:

```ts
import getUser from "./get_user.sql";

const get = getUser.bindClient(db);
const user = await get({ id: 1 });
```

## `.bindParams()`

To bind parameters without running the query, call `.bindParams()`:

```ts
import getUser from "./get_user.sql";

const bound = getUser.bindParams({ id: 1 });
```

Parameters are type-checked in `.bindParams()`. Pass bound queries to [`batch()`](https://reylo.dev/docs/typescript/api#batch) to run them atomically in one request.

## `batch()` (preview)

To run bound queries atomically on a driver with native batching, pass them to `batch()`:

**Neon**:

```ts
import { neon } from "@neondatabase/serverless";
import { batch } from "reylo";
import createUser from "./create_user.sql";
import getUser from "./get_user.sql";

const sql = neon(process.env.DATABASE_URL!);

const [, user] = await batch(sql, [
  createUser.bindParams({ name: "Ada" }),
  getUser.bindParams({ id: 1 }),
]);
```

**libSQL**:

```ts
import { createClient } from "@libsql/client";
import { batch } from "reylo";
import createUser from "./create_user.sql";
import getUser from "./get_user.sql";

const db = createClient({
  url: process.env.DATABASE_URL!,
  authToken: process.env.DATABASE_AUTH_TOKEN,
  intMode: "bigint",
});

const [, user] = await batch(db, [
  createUser.bindParams({ name: "Ada" }),
  getUser.bindParams({ id: 1 }),
]);
```

The return value is a tuple of each query's `.run()` result, or an array when built with `.map()`. Parameters are checked and encoded before sending. If any statement fails, `batch()` rejects with the driver's error and writes nothing. An error starting with "The batch committed" happened while reading a result after every write landed. On libSQL, set `intMode: "bigint"`: with the default, an integer past 2^53 throws a `RangeError`, which over `libsql://` can come after the commit.

Supported clients:

- **Neon (`@neondatabase/serverless` 0.9.5+):** The `neon()` HTTP function, sent as one `sql.transaction([...])` HTTP request.
- **libSQL (`@libsql/client`):** A client (`libsql://` or `file:`) or a transaction from `client.transaction()`.
- **Turso's engine (`@tursodatabase/database` 0.7+):** The `connect()` database, a `.transactionAsync()` transaction, or the synchronous `Database` from `@tursodatabase/database/compat`.
- **Cloudflare D1:** A D1 binding or a session from `.withSession()` ([D1 batches](https://reylo.dev/docs/d1#batches)).
- **Drizzle:** A Drizzle connection over any client above, or a Drizzle transaction over libSQL or Turso.

Inside an open transaction, the batch runs in it. A statement that fails leaves the ones before it to the transaction. There, "The batch committed" means the batch ran in it. On libSQL and Turso, a batch whose queries only read runs as a read transaction, so read-only tokens work. Any other batch runs as a write transaction. On Turso's engine, a `BIGINT` past 2^53 in a batch's result throws after the commit, where `.run()` returns it exactly. So does a whole `REAL` past 2^53 in a column that may hold an `INTEGER`. Every other client is refused. Use `.run()` inside the driver's own transaction instead. Passing a MySQL, ClickHouse or SQL Server query is a type error. So is mixing two databases' queries.

## `.watch()` (preview)

To watch a query on a live-query client, call `.watch()`. Pass a client implementing `~standard.watch`, the query's parameters, and optional client options:

```ts
import getUser from "./get_user.sql";

const stream = getUser.watch(live, { id: 1 }, { every: 5000 });
```

Reylo has no live-query engine of its own. Parameters match `.run()` and are omitted when a query takes none. The client decides the options type, return type, and which queries pass the type check. For example, a diffing client can require `ordered: true` from [Standard Query](https://reylo.dev/docs/postgres#standard-query), while a polling client can accept any order. Passing a client without `~standard.watch` or for another dialect fails the type check and throws a `TypeError`. A query that may write throws one too.

### Binding and dynamic queries

Calling `.bindClient()` on a live-query client exposes `.watch()` on the returned function. Calling `.bindParams()` exposes `.watch()` on the bound query:

```ts
import getUser from "./get_user.sql";

const get = getUser.bindClient(live);
const stream = get.watch({ id: 1 }, { every: 5000 });

const bound = getUser.bindParams({ id: 1 });
const sameStream = bound.watch(live, { every: 5000 });
```

You can watch a read-only query with paging or a count. A count narrows a list query to one row. On polling clients, `.watch()` throws a `TypeError` if the SQL includes a filter or sort from `.extend()`, even on a bound query.

### Implementing a client

Implement `StandardWatchV1` from `reylo` on a client's `"~standard"` object. Like Standard Schema, `StandardWatchV1` is type-only, so a library can copy it with no runtime dependency:

```ts
import type { StandardWatchV1 } from "reylo";

interface PollTypes extends StandardWatchV1.Types {
  readonly options: { readonly every?: number };
  readonly result: AsyncIterable<this["output"]>;
  // optional: a one-key object instead of unknown refuses a query at type-check time
  // readonly requires: this["isList"] extends false ? unknown
  //   : this["ordered"] extends true ? unknown
  //   : { readonly "A watched list needs a total order": true };
}

const client: StandardWatchV1<"postgres", PollTypes> = {
  "~standard": {
    version: 1,
    vendor: "poll",
    watch: {
      dialect: "postgres",
      subscribe(query, input, options) {
        // run query["~standard"].query: encode(input), then decode(rows), every `every` ms
      },
    },
  },
};
```

Inside `StandardWatchV1.Types`, a client reads query metadata through `this` and defines its own types:

| Member | Role |
| --- | --- |
| `this["input"]`, `this["output"]` | Inferred parameter and decoded result types |
| `this["cardinality"]`, `this["isList"]`, `this["ordered"]` | Row count, whether the result is a list (`boolean` when the cardinality is unknown), and total-order flag |
| `options`, `result` | Caller options type and `.watch()` return type |
| `requires` (optional) | `unknown` when accepted, or a one-key object naming why the type check refuses the query |

Each call to `subscribe(query, input, options)` receives the query object, the caller's input, and options as passed. When the caller leaves the parameters out, `input` is `undefined`.
