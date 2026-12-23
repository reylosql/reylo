# PlanetScale

> How to use Reylo with PlanetScale. The drivers that run your queries, the local MySQL server the type check reads, keeping its schema in step, Insights, and PlanetScale Postgres.

A PlanetScale MySQL database is MySQL, so everything on the [MySQL](https://reylo.dev/docs/mysql) page holds for it.

| | |
| --- | --- |
| Dialect | MySQL, served through Vitess; a [PlanetScale Postgres](https://reylo.dev/docs/planetscale#planetscale-postgres) database is Postgres |
| What the type check reads | A MySQL 8.0.38 or later server with your schema, such as a local one |
| Drivers | `@planetscale/database` 1.14 or later (not 2.0), `mysql2`, and Drizzle |
| Schema | The migrations you deploy to PlanetScale, applied to that server too |
| Monitoring | Insights shows the `.sql` file each query came from |

```sql
create table users (
  id int auto_increment primary key,
  name varchar(100) not null,
  email varchar(255)
);
```

## Drivers

Pass a client from `@planetscale/database`, `mysql2` or Drizzle to `.run()`.

### `@planetscale/database`

Pass a connection from `connect()`, a `Client`, or the transaction that `.transaction()` hands its callback:

`main.ts`:

```ts
import { connect } from "@planetscale/database";
import getUser from "./get_user.sql";

const db = connect({ url: process.env.DATABASE_URL! });
const user = await getUser.run(db, { id: 1 });
//    ^? const user: {
//           id: Id<number, "users.id">;
//           name: string;
//           email: string | null;
//       } | null

await db.transaction((tx) => getUser.run(tx, { id: 1 }));
```

`get_user.sql`:

```sql
select id, name, email
from users
where id = :id
```

About the driver:

- Use 1.14 or later. Earlier 1.x releases quote `bigint` parameters, so MySQL compares them as floats. Values from 2^53 up can then match adjacent rows.
- Version 2.0 isn't supported, since it can't bind parameters.
- The driver sends each query over HTTP, so it runs where there are no TCP sockets, as in [Cloudflare Workers](https://reylo.dev/docs/d1#setup).
- It rounds a `FLOAT` to its shorter text, such as `1.1`. The `mysql2` driver returns its [exact value](https://reylo.dev/docs/mysql#decimals).

### `mysql2`

Pass a pool, or a connection taken from one, which can run a transaction:

`main.ts`:

```ts
import mysql from "mysql2/promise";
import getUser from "./get_user.sql";

const db = mysql.createPool(process.env.DATABASE_URL!);
const user = await getUser.run(db, { id: 1 });

const conn = await db.getConnection();
await conn.beginTransaction();
await getUser.run(conn, { id: 1 });
await conn.commit();
conn.release();
```

`get_user.sql`:

```sql
select id, name, email
from users
where id = :id
```

PlanetScale's connection string for Node ends with an `ssl` setting, which `mysql2` reads to check the server's certificate:

`.env`:

```sh
DATABASE_URL=mysql://…/app?ssl={"rejectUnauthorized":true}
```

### sqlx

In Rust, pass an sqlx pool, or the transaction `.begin()` gives:

`main.rs`:

```rust
#[reylo::sql("select id, name, email from users where id = :id")]
pub mod get_user {}

let db = sqlx::MySqlPool::connect(&std::env::var("DATABASE_URL")?).await?;
let user = get_user::Query { id: 1 }.run(&db).await?;

let mut tx = db.begin().await?;
get_user::Query { id: 1 }.run(&mut *tx).await?;
tx.commit().await?;
```

`get_user.sql`:

```sql
select id, name, email
from users
where id = :id
```

Write MySQL's own `ssl-mode` in the connection string, which sqlx and Reylo both read, and turn on sqlx's `tls-rustls` feature:

`.env`:

```sh
DATABASE_URL=mysql://…/app?ssl-mode=VERIFY_IDENTITY
```

### Drizzle

Pass a Drizzle connection made over a `Client` from `@planetscale/database`:

`main.ts`:

```ts
import { Client } from "@planetscale/database";
import { drizzle } from "drizzle-orm/planetscale-serverless";
import getUser from "./get_user.sql";

const db = drizzle(new Client({ url: process.env.DATABASE_URL! }));
const user = await getUser.run(db, { id: 1 });
```

`get_user.sql`:

```sql
select id, name, email
from users
where id = :id
```

## Local database

The type check reads a MySQL server with your schema. PlanetScale serves MySQL through Vitess, which answers prepared statements itself and doesn't return MySQL's parameter types. Run MySQL 8.0.38 or later locally:

**Terminal**:

```sh
docker run -d -p 3306:3306 -e MYSQL_DATABASE=app \
  -e MYSQL_ALLOW_EMPTY_PASSWORD=yes mysql:8.4
```

Point [`direct_url`](https://reylo.dev/docs/configuration#direct_url) at it:

`.reylo.yaml`:

```yaml
# local mysql, migrations applied
direct_url: mysql://root@127.0.0.1:3306/app
```

Why a local server:

- Set it in `.reylo.yaml`, so that `DATABASE_URL` stays your app's PlanetScale connection string. Without it, the type check reads `DATABASE_URL`.
- Your queries still run on PlanetScale, through the client you pass to `.run()`.

## Schema

Apply each migration you deploy to PlanetScale to the local server too, with the same tool:

**Terminal**:

```sh
for file in migrations/*.sql; do
  mysql -h 127.0.0.1 -u root app < "$file"
done
```

With other tools:

- With Prisma or Drizzle Kit, run its [migrate command](https://reylo.dev/docs/deployment#schema) against the local server.
- In CI, [start MySQL as a service](https://reylo.dev/docs/deployment#mysql) and apply the same migrations before the type check.
- A host that builds before it migrates, such as Vercel, needs [a MySQL server of its own](https://reylo.dev/docs/deployment#build-before-migrate) for the build.

## Insights

Each query Reylo sends ends with a [sqlcommenter](https://reylo.dev/docs/configuration#sqlcommenter) comment that names its file. PlanetScale's Insights reads it as the query's `file` tag:

**What Reylo sends for queries/get_user.sql, by default**:

```sql
select id, name, email from users where id = ? /*file='queries%2Fget_user.sql'*/
```

## PlanetScale Postgres

A PlanetScale Postgres database is Postgres. Point `direct_url` at its direct connection on port 5432. PgBouncer on port 6432 can fail to describe a query, and [migrations](https://reylo.dev/docs/migrate/postgres) refuse it:

`.env`:

```sh
# pgbouncer, for your app
DATABASE_URL=postgres://…:6432/…
# the direct connection, for the type check and migrations
DIRECT_DATABASE_URL=postgres://…:5432/…
```

Then point Reylo at the direct connection:

`.reylo.yaml`:

```yaml
direct_url: ${DIRECT_DATABASE_URL}
```

Run your queries with any [Postgres driver](https://reylo.dev/docs/postgres#drivers).
