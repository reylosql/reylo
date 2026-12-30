# PlanetScale

> How to use Reylo with PlanetScale. The drivers that run your queries, the local MySQL server the type check reads, keeping its schema in step, Insights, and PlanetScale Postgres.

A PlanetScale MySQL database is MySQL, so everything on the [MySQL](https://reylo.dev/docs/mysql) page applies.

| | |
| --- | --- |
| Dialect | MySQL, served through Vitess. A [PlanetScale Postgres](https://reylo.dev/docs/planetscale#planetscale-postgres) database is Postgres |
| What the type check reads | A MySQL 8.0.38 or later server with your schema, such as a local one |
| Drivers | `@planetscale/database` 1.20.2 or later (not 2.0), `mysql2`, and Drizzle |
| Schema | The migrations you deploy to PlanetScale. Apply them to that server too |
| Monitoring | Insights shows the `.sql` file each query came from |

```sql
create table users (
  id int auto_increment primary key,
  name varchar(100) not null,
  email varchar(255)
);
```

## Drivers

Query PlanetScale over HTTP with its own driver, or over a connection with `mysql2`. Drizzle works over either.

### `@planetscale/database`

Pass a connection from `connect()`, a `Client`, or the transaction that `.transaction()` hands its callback:

`main.ts`:

```ts
import { connect } from "@planetscale/database";
import { reylo } from "reylo/adapters/planetscale";
import getUser from "./get_user.sql";

const db = reylo(connect({ url: process.env.DATABASE_URL! }));
const user = await db.run(getUser, { id: 1 });
//    ^? const user: {
//           id: Id<number, "users.id">;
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

About the driver:

- Use 1.20.2 or later. Earlier 1.x releases quote `bigint` parameters, so MySQL compares them as floats. Values from 2^53 up can then match adjacent rows.
- Version 2.0 isn't supported, since it can't bind parameters.
- The driver sends each query over HTTP, so it works without TCP sockets, as in [Cloudflare Workers](https://reylo.dev/docs/d1#setup).
- It rounds a `FLOAT` to its shorter text, such as `1.1`. The `mysql2` driver returns its [exact value](https://reylo.dev/docs/mysql#decimals).

### `mysql2`

Pass a pool, or a connection taken from one:

`main.ts`:

```ts
import mysql from "mysql2/promise";
import { reylo } from "reylo/adapters/mysql2";
import getUser from "./get_user.sql";

const db = reylo(mysql.createPool(process.env.DATABASE_URL!));
const user = await db.run(getUser, { id: 1 });
```

`get_user.sql`:

```sql
select id, name, email
from users
where id = :id
```

PlanetScale's connection string for Node ends with an `ssl` setting. With it, `mysql2` checks the server's certificate:

`.env`:

```sh
DATABASE_URL=mysql://…/app?ssl={"rejectUnauthorized":true}
```

### sqlx

In Rust, pass an sqlx pool, or the transaction `.begin()` gives:

`main.rs`:

```rust
#[reylo::sqlx::sql("select id, name, email from users where id = :id")]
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

Write MySQL's own `ssl-mode` in the connection string. Both sqlx and Reylo read it. Turn on sqlx's `tls-rustls` feature:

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
import { reylo } from "reylo/adapters/planetscale";
import getUser from "./get_user.sql";

const db = reylo(drizzle(new Client({ url: process.env.DATABASE_URL! })));
const user = await db.run(getUser, { id: 1 });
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

- Set it in `.reylo.yaml`, so `DATABASE_URL` stays your app's PlanetScale connection string. Without it, the type check reads `DATABASE_URL`.
- Your queries still run on PlanetScale, through the client you pass to `reylo()`.

## Schema

Apply each migration to the local server too, with the same tool you use for PlanetScale:

**Terminal**:

```sh
for file in migrations/*.sql; do
  mysql -h 127.0.0.1 -u root app < "$file"
done
```

With other tools:

- With Prisma or Drizzle Kit, run its [migrate command](https://reylo.dev/docs/deployment#schema) against the local server.
- In CI, [start MySQL as a service](https://reylo.dev/docs/deployment#mysql) and apply the same migrations before the type check.
- If your host builds before it migrates, as Vercel does, the build needs [a MySQL server of its own](https://reylo.dev/docs/deployment#build-before-migrate).

## Insights

Reylo ends each query with a [sqlcommenter](https://reylo.dev/docs/configuration#sqlcommenter) comment that names its file. PlanetScale's Insights shows it as the query's `file` tag:

**What Reylo sends for queries/get_user.sql, by default**:

```sql
select id, name, email from users where id = ? /*file='queries%2Fget_user.sql'*/
```

## PlanetScale Postgres

A PlanetScale Postgres database is Postgres. Use its direct connection, on port 5432, as `direct_url`. PgBouncer, on port 6432, can fail to describe a query, and [migrations](https://reylo.dev/docs/migrate/postgres) refuse it:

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
