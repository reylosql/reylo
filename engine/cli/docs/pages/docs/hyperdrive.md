# Cloudflare Hyperdrive

> How to use Reylo with Postgres or MySQL in a Cloudflare Worker through Hyperdrive. The drivers that work, the database the type check reads, and how soon a schema change shows.

Query Postgres and MySQL from a Worker through Hyperdrive, Cloudflare's connection pool. Everything on the [Postgres](https://reylo.dev/docs/postgres) and [MySQL](https://reylo.dev/docs/mysql) pages applies. Set up the Vite plugin as on [Cloudflare D1](https://reylo.dev/docs/d1#setup).

| | |
| --- | --- |
| Queries run on | Reylo's [client](https://reylo.dev/docs/typescript/client) for Postgres or MySQL, or an [adapter](https://reylo.dev/docs/typescript/adapters) |
| The type check reads | Your development database, through [`direct_url`](https://reylo.dev/docs/configuration#direct_url), never Hyperdrive |
| Node's APIs | Needed. Set a compatibility date of 2026-08-04 or later, or the `nodejs_compat` flag |

## Postgres

Make a client in the handler, with the binding's connection string:

`main.ts`:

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

A connection belongs to the request that opened it, so requests can't share a client.

## MySQL

Connect the same way, with `reylo/mysql`:

`main.ts`:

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

Hyperdrive refuses MySQL's prepared statements. Reylo writes each value into the statement there, quoted for the session.

## Your own driver

Pass a client you made to its adapter, and close it with `ctx.waitUntil()`. On MySQL, use the Hyperdrive entry points for [`mysql2`](https://reylo.dev/docs/mysql#mysql2) and [`mariadb`](https://reylo.dev/docs/mysql#mariadb):

**pg**:

```ts
import { Client } from "pg";
import { reylo } from "reylo/adapters/pg";
import getUser from "./get_user.sql";

export default {
  async fetch(request: Request, env: { HYPERDRIVE: Hyperdrive }, ctx: ExecutionContext) {
    const client = new Client({ connectionString: env.HYPERDRIVE.connectionString });
    await client.connect();
    const user = await reylo(client).run(getUser, { id: 1 });
    ctx.waitUntil(client.end());
    return Response.json(user);
  },
};
```

**Drizzle Postgres**:

```ts
import { connect } from "drizzle-orm/postgres/client";
import { reylo } from "reylo/adapters/drizzle";
import getUser from "./get_user.sql";

export default {
  async fetch(request: Request, env: { HYPERDRIVE: Hyperdrive }, ctx: ExecutionContext) {
    const client = await connect({ url: env.HYPERDRIVE.connectionString });
    const user = await reylo(client).run(getUser, { id: 1 });
    ctx.waitUntil(client.end());
    return Response.json(user);
  },
};
```

**mysql2**:

```ts
import mysql from "mysql2/promise";
import { reylo } from "reylo/adapters/mysql2-hyperdrive";
import getUser from "./get_user.sql";

export default {
  async fetch(request: Request, env: { HYPERDRIVE: Hyperdrive }, ctx: ExecutionContext) {
    const { host, port, user, password, database } = env.HYPERDRIVE;
    const conn = await mysql.createConnection({
      host,
      port,
      user,
      password,
      database,
      disableEval: true, // required in Workers
    });
    const row = await reylo(conn).run(getUser, { id: 1 });
    ctx.waitUntil(conn.end());
    return Response.json(row);
  },
};
```

**mariadb**:

```ts
import mariadb from "mariadb";
import { reylo } from "reylo/adapters/mariadb-hyperdrive";
import getUser from "./get_user.sql";

export default {
  async fetch(request: Request, env: { HYPERDRIVE: Hyperdrive }, ctx: ExecutionContext) {
    const { host, port, user, password, database } = env.HYPERDRIVE;
    const conn = await mariadb.createConnection({ host, port, user, password, database });
    const row = await reylo(conn).run(getUser, { id: 1 });
    ctx.waitUntil(conn.end());
    return Response.json(row);
  },
};
```
