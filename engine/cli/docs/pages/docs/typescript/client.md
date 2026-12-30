# Client

> Reylo's clients for Postgres, MySQL, and SQLite. Connect, write SQL in place, set transaction options, read from replicas, and log statements.

Postgres, MySQL, and SQLite each have a client, ready to import:

**Postgres**:

```ts
import { sql } from "reylo/postgres";
import getUser from "./get_user.sql";

const user = await sql.run(getUser, { id: 1 });
```

**MySQL**:

```ts
import { sql } from "reylo/mysql";
import getUser from "./get_user.sql";

const user = await sql.run(getUser, { id: 1 });
```

**SQLite**:

```ts
import { sql } from "reylo/sqlite";
import getUser from "./get_user.sql";

const user = sql.run(getUser, { id: 1 });
```

It connects to `DATABASE_URL` when the first query runs.

## Connecting

To connect to another database, or to set options, make a client yourself:

**Postgres**:

```ts
import { Database } from "reylo/postgres";

export const sql = new Database("postgres://localhost:5432/app", { max: 20 });
```

**MySQL**:

```ts
import { Database } from "reylo/mysql";

export const sql = new Database("mysql://localhost:3306/app", { connectionLimit: 20 });
```

**SQLite**:

```ts
import { DatabaseSync } from "reylo/sqlite";

export const sql = new DatabaseSync("app.db", { readOnly: true });
```

Each client is a driver you may already use, with Reylo's methods added:

| Import | Driver |
| --- | --- |
| `reylo/postgres` | [postgres.js](https://github.com/porsager/postgres) |
| `reylo/mysql` | [mysql2](https://github.com/sidorares/node-mysql2) |
| `reylo/sqlite` | [node:sqlite](https://nodejs.org/api/sqlite.html), on Node and Bun |

It takes that driver's options and has all of its methods. To switch an app over, change the import:

`postgres.js`:

```ts
import postgres from "postgres";
import { Database as postgres } from "reylo/postgres";

const sql = postgres("postgres://localhost:5432/app");
```

**mysql2**:

```ts
import { createPool } from "mysql2/promise";
import { Database as createPool } from "reylo/mysql";

const pool = createPool("mysql://localhost:3306/app");
```

**node:sqlite**:

```ts
import { DatabaseSync } from "node:sqlite";
import { DatabaseSync } from "reylo/sqlite";

const db = new DatabaseSync("app.db");
```

## Writing SQL in place

For a statement that doesn't need a file, use `sql` as a tag. Each value is sent as a parameter:

```ts
const name = "Ada";
const users = await sql`select id, email from users where name = ${name}`;
```

Reylo doesn't infer these. Pass the type of the rows yourself:

```ts
const users = await sql<{ id: number }[]>`select id from users`;
```

Call `sql()` to write names, lists, and whole rows:

```ts
const users = [{ name: "Ada" }, { name: "Grace" }];

await sql`insert into users ${sql(users)}`;
await sql`update users set ${sql({ name: "Ada" })} where id in ${sql([1, 2])}`;
await sql`select ${sql("name")} from ${sql("users")}`;
```

To write only some of an object's keys, name them. Do so for any object that came with a request:

```ts
await sql`update users set ${sql(body, "name", "email")} where id = ${1}`;
```

## Transaction options

Pass options before the function you give to [`.transaction()`](https://reylo.dev/docs/typescript/api#transactions):

```ts
await sql.transaction({ retries: 3 }, async (tx) => {
  await tx.run(createUser, { name: "Ada" });
});
```

These are the options:

| Option | What it does |
| --- | --- |
| `isolationLevel` | What the transaction sees of others. One of `"read uncommitted"`, `"read committed"`, `"repeatable read"`, and `"serializable"` |
| `readOnly` | Refuses writes. Runs on a [replica](https://reylo.dev/docs/typescript/client#read-replicas) where there is one |
| `retries` | How many times to run your function again after a deadlock, a serialization failure, or a lost connection |
| `signal` | Rolls back when it aborts |
| `deferrable` | Postgres only. Waits for a snapshot that can't fail to serialize |

On SQLite, `readOnly` is the only one.

To end a transaction yourself, leave out the function. It rolls back unless you commit:

```ts
await using tx = await sql.transaction();
await tx.run(createUser, { name: "Ada" });
await tx.commit();
```

## Read replicas

List your replicas, and queries that only read run there:

**Postgres**:

```ts
import { Database } from "reylo/postgres";

const sql = new Database(process.env.DATABASE_URL, {
  replicas: [process.env.REPLICA_URL],
});
```

**MySQL**:

```ts
import { Database } from "reylo/mysql";

const sql = new Database(process.env.DATABASE_URL, {
  replicas: [process.env.REPLICA_URL],
});
```

Reylo knows which imported queries only read. Writes, transactions, and SQL written in place run on the primary.

A read never misses a committed write. Before each one, Reylo checks that the replica has caught up. If it hasn't within 50 ms, the query runs on the primary. To skip the check, pass `staleReads: true`:

```ts
const sql = new Database(process.env.DATABASE_URL, {
  replicas: [process.env.REPLICA_URL],
  staleReads: true,
});
```

On MySQL, the check needs `gtid_mode=ON`. Without it, Reylo warns and reads from the primary.

## Logging

To print each statement, pass `log: true`:

```ts
const sql = new Database(process.env.DATABASE_URL, { log: true });
```

It shows the values, the row count, and the time:

```ansi
select id, name, email from users where id = $1::int ["1"] (1 row, 0.2 ms)
update users set name = $1 where id = $2 ["Grace", 1] (1 row, 1.0 ms)
select nme from users (failed: column "nme" does not exist, 0.4 ms)
```

Pass a function to handle each one yourself:

```ts
const sql = new Database(process.env.DATABASE_URL, {
  log: ({ sql, ms, error }) => {
    if (error || ms > 100) console.warn(sql, ms, error);
  },
});
```

## Closing

An idle connection closes after 30 seconds, and none keeps your script running. To close them all, call `.close()`:

```ts
await sql.close();
```

A client declared with `await using` closes when its scope ends:

```ts
await using sql = new Database(process.env.DATABASE_URL);
```

## Cloudflare Workers

A connection belongs to the request that opened it. Make a client in the handler, with [Hyperdrive](https://reylo.dev/docs/hyperdrive)'s connection string:

**Postgres**:

```ts
import { Database } from "reylo/postgres";
import getUser from "./get_user.sql";

export default {
  async fetch(request: Request, env: { HYPERDRIVE: Hyperdrive }) {
    const sql = new Database(env.HYPERDRIVE.connectionString);
    return Response.json(await sql.run(getUser, { id: 1 }));
  },
};
```

**MySQL**:

```ts
import { Database } from "reylo/mysql";
import getUser from "./get_user.sql";

export default {
  async fetch(request: Request, env: { HYPERDRIVE: Hyperdrive }) {
    const sql = new Database(env.HYPERDRIVE.connectionString);
    return Response.json(await sql.run(getUser, { id: 1 }));
  },
};
```
