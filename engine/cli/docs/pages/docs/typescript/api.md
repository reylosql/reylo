# API

> Run imported SQL files in TypeScript with driver bindings, transactions, streaming, typed error handling, batches, and live queries.

Write a query in a `.sql` file, import it, and run it with Reylo's client. Use any function, operator, or syntax your database supports.

`main.ts`:

```ts
import { sql } from "reylo/postgres";
import getUser from "./get_user.sql";

const user = await sql.run(getUser, { id: 1 });
```

`get_user.sql`:

```sql
select id, name, email from users where id = :id::int
```

Postgres, MySQL, and SQLite each have a [client](https://reylo.dev/docs/typescript/client). For any other database or driver, use an [adapter](https://reylo.dev/docs/typescript/adapters).

## `.run()`

To run a query, pass it to `.run()` with its parameters:

```ts
import getUser from "./get_user.sql";

const user = await sql.run(getUser, { id: 1 });
//    ^? const user: {
//           id: Id<number, "public.users.id">;
//           name: string;
//           email: string | null;
//       } | null
```

When the database refuses a query, `.run()` throws the driver's error unchanged.

### Synchronous clients

On SQLite, Reylo's client returns the result directly, with no promise to await:

```ts
import { sql } from "reylo/sqlite";
import getUser from "./get_user.sql";

const user = sql.run(getUser, { id: 1 });
//    ^? const user: {
//           id: Id<number, "main.users.id">;
//           name: string;
//           email: string | null;
//       } | null
```

These adapters do too:

- `better-sqlite3`, `node:sqlite`, and `bun:sqlite`
- SQLite Wasm and `sql.js`
- Cloudflare Durable Objects storage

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
{ title: string; id: Id<number, "main.posts.id"> }
// Returns
{ id: Id<number, "main.posts.id"> } | null
```

SQL Server:

```sql
update posts set title = @title
output inserted.id
where id = @id
```

```ts
// Params
{ title: string; id: Id<number, "dbo.posts.id"> }
// Returns
{ id: Id<number, "dbo.posts.id"> } | null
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
{ user_id: Id<number, "main.users.id"> }
// Returns
{ id: Id<number, "main.posts.id"> }[]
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

## Cancellation (preview)

Pass `{ signal }` after the parameters to cancel a query or set a timeout:

```ts
import getUser from "./get_user.sql";
import listPosts from "./list_posts.sql";

const controller = new AbortController();
const user = await sql.run(getUser, { id: 1 }, { signal: controller.signal });

// a query with no parameters takes {} (or undefined) before the options
const posts = await sql.run(listPosts, {}, { signal: AbortSignal.timeout(5000) });
```

How cancellation behaves:

- If the signal is already aborted, `.run()` rejects with `signal.reason` without contacting the database.
- Reylo's clients for Postgres and MySQL cancel a running query on the server. With an adapter, it depends on your driver. See the notes for [Postgres](https://reylo.dev/docs/postgres#drivers), [MySQL](https://reylo.dev/docs/mysql#drivers), [SQLite](https://reylo.dev/docs/sqlite#drivers), [ClickHouse](https://reylo.dev/docs/clickhouse#client), and [SQL Server](https://reylo.dev/docs/sqlserver#driver).
- A cancelled call rejects with `signal.reason` and removes its listener, so one signal can serve many calls. Inside a transaction, a cancelled query fails the transaction like any error.
- Synchronous clients do not take a signal.

## `.try()`

To get your database's errors as values, use `.try()`. It returns `{ value }`, or `{ error }` when the database refuses the query:

**main.ts (Postgres)**:

```ts
import createUser from "./create_user.sql";

const result = await sql.try(createUser, {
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

const result = await sql.try(createUser, {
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

const result = await sql.try(createUser, {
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

const result = await db.try(createUser, {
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

const result = await db.try(createUser, {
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

const result = await sql.try(createUser, { name: "Ada", email: "ada@example.com" });
if (result.error) console.error(postgresErrors[result.error.code]); // "unique_violation"
```

The error maps are `postgresErrors`, `mysqlErrors`, and `clickhouseErrors`. Your bundle includes a map only if you import it.

Reylo narrows each error to the names it can carry. A unique violation names one of the unique keys on the tables the query writes. Your own triggers and functions turn this off. Your database's page lists what it narrows.

- The fields are the same for every driver. The driver's own error is the `cause`. Any other error, such as a refused connection, still throws.
- A cancelled query rejects with `signal.reason` instead of returning `{ error }`, even when the database reports a cancel error. Any other database error from the query still comes back as `{ error }`.
- The file exports the error's type as `QueryError`.
- In a [transaction](https://reylo.dev/docs/typescript/api#transactions), `tx.try()` lets the transaction continue after a database error, including on Postgres. A MySQL `ER_LOCK_DEADLOCK` (errno 1213) rolls back the whole transaction and makes later calls on `tx` throw.

## `.transaction()`

To run queries in one transaction, pass a function to `.transaction()`. Both inserts land, or neither:

```ts
import createUser from "./create_user.sql";

await sql.transaction(async (tx) => {
  await tx.run(createUser, { name: "Ada" });
  await tx.run(createUser, { name: "Grace" });
});
```

Commits when your function returns, and resolves to its return value. If your function throws, the transaction rolls back and rethrows the error.

Open a transaction inside another to undo only part of the work:

```ts
import createUser from "./create_user.sql";

await sql.transaction(async (tx) => {
  await tx.run(createUser, { name: "Ada" });
  try {
    await tx.transaction(async (inner) => {
      await inner.run(createUser, { name: "Grace" });
      await sendInvite("Grace"); // when this throws, only Grace is undone
    });
  } catch (error) {
    console.error(error);
  }
});
```

An inner transaction runs on a savepoint. So does `tx.try()` on Postgres, where a failed query would otherwise end the transaction.

To write a helper that accepts either `sql` or a transaction, type its parameter as `Transaction`:

```ts
import type { Transaction } from "reylo/postgres";
import createUser from "./create_user.sql";

const addPair = async (tx: Transaction) => {
  await tx.run(createUser, { name: "Ada" });
  await tx.run(createUser, { name: "Grace" });
};
await sql.transaction(addPair);
```

How transactions behave:

- Run every query on `tx`, and await it. A call made after the transaction ends throws.
- Concurrent calls on one transaction run in the order they started, on every driver. With `Promise.all()` or a nested transaction beside a query, a rollback never undoes the sibling query.
- Use `tx` inside the function, not `sql`. On single-connection clients, such as SQLite or `pg.Client`, `sql.run()` throws. On a pool, it runs on another connection, outside the transaction.
- On synchronous SQLite drivers, pass a synchronous function.
- On SQLite, transactions opened by Reylo take the write lock up front (`begin immediate`). No other connection can write between your reads and your writes. If another connection holds the lock, `sql.transaction()` waits for the busy timeout, 5 seconds on Reylo's client. Then it throws `SQLITE_BUSY` without running your function.
- ClickHouse has no transactions. D1 and Neon's `neon()` run several queries as one [batch](https://reylo.dev/docs/typescript/api#batch).

## `.stream()`

To read a query's rows a few at a time, use `.stream()`:

```ts
import userPosts from "./user_posts.sql";

for await (const post of sql.stream(userPosts, { user_id: 1 })) {
  console.log(post);
}
```

It's on all three of Reylo's clients, and on the adapters for `pg` and postgres.js.

On Postgres, the first page returns 128 rows, and later pages target about 4 MB. Pass a fixed page size or timeout after the parameters:

```ts
import userPosts from "./user_posts.sql";

const options = { pageSize: 512, signal: AbortSignal.timeout(5000) };
for await (const post of sql.stream(userPosts, { user_id: 1 }, options)) {
  console.log(post);
}
```

A stream holds a pool connection until it finishes. Inside the loop, don't await another query on an exhausted pool. How streams behave:

- Streams only take read-only queries that return a list.
- The next rows are fetched once you've read the current ones.
- Breaking, throwing, or aborting releases the connection.
- On Postgres, its cursor runs in a read-only transaction, so it works through a pooler such as PgBouncer.

## `.batch()` (preview)

To send several queries in one request, use `.batch()`. Your driver must have batches of its own. Either every query lands, or none:

**Neon**:

```ts
import { neon } from "@neondatabase/serverless";
import { reylo } from "reylo/adapters/neon";
import createUser from "./create_user.sql";
import getUser from "./get_user.sql";

const db = reylo(neon(process.env.DATABASE_URL!));

const [, user] = await db.batch([
  createUser.bindParams({ name: "Ada" }),
  getUser.bindParams({ id: 1 }),
]);
```

**libSQL**:

```ts
import { createClient } from "@libsql/client";
import { reylo } from "reylo/adapters/libsql";
import createUser from "./create_user.sql";
import getUser from "./get_user.sql";

const client = createClient({
  url: process.env.DATABASE_URL!,
  authToken: process.env.DATABASE_AUTH_TOKEN,
  intMode: "bigint",
});
const db = reylo(client);

const [, user] = await db.batch([
  createUser.bindParams({ name: "Ada" }),
  getUser.bindParams({ id: 1 }),
]);
```

Returns a tuple with each query's `.run()` result, or an array when built with `.map()`. Parameters are validated before sending. If any statement fails, nothing is written, and `.batch()` rejects with the driver's error.

Supported drivers:

- **Neon (`@neondatabase/serverless` 0.9.5+):** The `neon()` HTTP function, sent as one `sql.transaction([...])` request.
- **libSQL (`@libsql/client`):** A client (`libsql://` or `file:`) or transaction. Set `intMode: "bigint"` so integers past 2^53 don't throw a `RangeError` after commit.
- **Turso's engine (`@tursodatabase/database` 0.7+):** A `connect()` database or `.transactionAsync()` transaction. In a batch, a `BIGINT` past 2^53 throws after commit, though `.run()` returns it exactly. So does a whole `REAL` past 2^53 in a column that may hold an `INTEGER`.
- **Cloudflare D1:** A D1 binding or `.withSession()` session ([D1 batches](https://reylo.dev/docs/d1#batches)).
- **Drizzle:** A Drizzle connection over any client above, or a Drizzle transaction over libSQL or Turso.

Batch behavior:

- An error starting with `"The batch committed"` means every write landed, but decoding a result failed.
- Inside an open transaction, the batch joins it. If a statement fails, the earlier ones stay in that transaction. There, `"The batch committed"` only means that the batch ran.
- On libSQL and Turso, read-only batches run as read transactions so read-only tokens work. Other batches run as write transactions.
- On any other driver, use [`.transaction()`](https://reylo.dev/docs/typescript/api#transactions).

## `.watch()` (preview)

Some clients keep a query's result live. With [kybersql](https://kybersql.com), `.watch()` is right beside `.run()`. For any other client that implements Standard Watch, use `reylo/adapters/watch`:

```ts
import { reylo } from "reylo/adapters/watch";
import getUser from "./get_user.sql";

const live = reylo(client);
const users = live.watch(getUser, { id: 1 }, { every: 5000 });
```

Reylo has no live-query engine of its own. The client decides the options, return type, and which queries pass type checking:

- Diffing clients can require `ordered: true` from [Standard Query](https://reylo.dev/docs/postgres#standard-query), while polling clients can accept any order.
- Write queries and queries for another database are refused.
- Paged queries and `count()` queries are supported.
- Polling clients refuse filters or sorts from `.extend()`, since Reylo hasn't analyzed that SQL.

## Standard Watch (preview)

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

## `.sql`

To get the compiled query, with your database's own placeholders:

```ts
import getUser from "./get_user.sql";

getUser.sql; // "select id, name, email from users where id = $1::int"
```

To get the file as written, before Reylo compiles its [parameters](https://reylo.dev/docs/typescript/inference#named-parameters), use `.raw`. For its path in your project, use `.source`. It's useful in [logs and traces](https://reylo.dev/docs/typescript/observability).

## `.readOnly`

To check whether a query only reads, use `.readOnly`:

```ts
import getUser from "./get_user.sql";

getUser.readOnly;
//      ^? readOnly: boolean
```

It's `true` only when a query has no writes or side effects, so it's safe to retry after a lost connection. It's `false` when Reylo can't tell, and for:

- Writes, including in `with` queries, `into` clauses, views, policies, or functions.
- Row locks and session changes (`set`, user variables, `set_config`, or named and advisory locks).
- Queries that reach external hosts, files, or code Reylo can't inspect.

Dialect details:

- **Postgres:** User and extension functions use their declared volatility, which defaults to `volatile`.
- **MySQL:** Any query calling a stored function is `false`.
- **SQL Server:** Table reads are `false` for logins without `VIEW DEFINITION`.

Filters and sorts added with `.extend()` set `.readOnly` to `false`, because Reylo hasn't analyzed that SQL. Paging doesn't change it. With `count()`, only a filter does, since sorts are dropped.

## `.bindParams()`

To bind parameters without running the query, call `.bindParams()`:

```ts
import getUser from "./get_user.sql";

const bound = getUser.bindParams({ id: 1 });
```

Parameters are type-checked here. Pass bound queries to a [batch](https://reylo.dev/docs/typescript/api#batch).
