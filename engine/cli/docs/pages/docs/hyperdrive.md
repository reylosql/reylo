# Cloudflare Hyperdrive

> How to use Reylo with Postgres or MySQL in a Cloudflare Worker through Hyperdrive. The drivers that work, the database the type check reads, and how soon a schema change shows.

Reylo runs in a Worker on Postgres and MySQL through Hyperdrive, Cloudflare's connection pool. Everything on the [Postgres](https://reylo.dev/docs/postgres) and [MySQL](https://reylo.dev/docs/mysql) pages holds through it. Set up the Vite plugin as on [Cloudflare D1](https://reylo.dev/docs/d1#setup).

| | |
| --- | --- |
| Postgres | `pg`, postgres.js or Drizzle Postgres, with the binding's connection string, and Drizzle over `pg` |
| MySQL | `mysql2` or `mariadb`, with the binding's `host`, `port`, `user`, `password` and `database` |
| The type check reads | Your development database, through [`direct_url`](https://reylo.dev/docs/configuration#direct_url), never Hyperdrive |
| Node's APIs | `pg`, postgres.js, Drizzle Postgres, `mysql2` and `mariadb` need a compatibility date from 2026-08-04 on, or the `nodejs_compat` flag |

## Postgres

Connect with the binding's connection string and close the client with `ctx.waitUntil()`:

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

## MySQL

Hyperdrive refuses prepared statements. Use the dedicated Hyperdrive entry points for [`mysql2`](https://reylo.dev/docs/mysql#mysql2) and [`mariadb`](https://reylo.dev/docs/mysql#mariadb), which write values directly into the statement:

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
