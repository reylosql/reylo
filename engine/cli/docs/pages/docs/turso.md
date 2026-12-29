# Turso

> Use Reylo with Turso. Covers libSQL client queries, local SQLite type checking, Turso Cloud migrations, vectors, sqlean extensions and Turso's engine.

Turso Cloud runs libSQL, a fork of SQLite, so everything on the [SQLite](https://reylo.dev/docs/sqlite) page applies.

| | |
| --- | --- |
| Dialect | SQLite |
| The type check reads | A local SQLite file with your schema, never a `libsql://` URL |
| Turso Cloud | `@libsql/client`, with `reylo/adapters/libsql` |
| Turso's own engine | `@tursodatabase/database` 0.6.1 or later, with `reylo/adapters/turso` |
| Migrations | [`reylo migrate`](https://reylo.dev/docs/migrate) on Turso Cloud, through its `libsql://` URL. On Turso's own engine, `migrate(db)` |
| SQLite versions | Reylo's 3.54, plus each driver your `package.json` lists: 3.45.1 for `@libsql/client` and your installed `@tursodatabase/database` |
| libSQL's own SQL | Vector columns and indexes, the vector functions, `vector_top_k`, and `alter table … alter column` ([Vectors](https://reylo.dev/docs/turso#vectors)) |
| Extensions | The functions of the sqlean extensions Turso Cloud loads ([Extensions](https://reylo.dev/docs/turso#extensions)) |
| Turso's own engine's SQL | Full-text search, string UUIDs, and time functions ([Turso's own engine](https://reylo.dev/docs/turso#turso-engine)) |
| Rust | Types against the same local file. Apps on Turso's own engine, the `turso` crate, aren't supported yet. Neither is Turso Cloud, since sqlx has no libSQL client |

```sql
create table users (
  id integer primary key,
  name text not null,
  email text,
  settings text not null default '{}'
) strict;

create table docs (
  id integer primary key,
  title text not null,
  emb F32_BLOB(3)
);
create index docs_emb on docs (libsql_vector_idx(emb));
```

## Turso Cloud

Create an `@libsql/client` client with your database's URL and an auth token, and pass it to Reylo:

`main.ts`:

```ts
import { createClient } from "@libsql/client";
import { reylo } from "reylo/adapters/libsql";
import addUser from "./add_user.sql";
import findUser from "./find_user.sql";

const client = createClient({
  url: process.env.TURSO_DATABASE_URL!, // libsql://…
  authToken: process.env.TURSO_AUTH_TOKEN,
});
const db = reylo(client);

const user = await db.run(findUser, { id: 1 });

// both inserts land, or neither
await db.transaction(async (tx) => {
  await tx.run(addUser, { name: "Ada" });
  await tx.run(addUser, { name: "Grace" });
});
```

`find_user.sql`:

```sql
select id, name, email from users where id = :id
```

`add_user.sql`:

```sql
insert into users (name) values (:name)
```

About the client:

- With the default `intMode`, libSQL throws a `RangeError` on an integer past 2^53. For exact integers, set `intMode: "bigint"`. Over `libsql://`, that error from a [`.batch()`](https://reylo.dev/docs/typescript/api#batch) can come after the commit.
- A Drizzle connection over `@libsql/client` works too ([Drizzle](https://reylo.dev/docs/sqlite#drizzle)).
- Run several queries in one request with [`.batch()`](https://reylo.dev/docs/typescript/api#batch).
- A `@tursodatabase/serverless` client isn't supported. Use `@libsql/client`, or Drizzle over it, with your `libsql://` URL.

## Local database

Make a local SQLite file from a dump of your Turso database:

```sh
turso db shell app .dump > dump.sql
sqlite3 dev.db < dump.sql
```

Or run your migrations into a new file:

```sh
for file in migrations/*.sql; do sqlite3 dev.db < "$file"; done
```

Point [`direct_url`](https://reylo.dev/docs/configuration#direct_url) at it:

`.reylo.yaml`:

```yaml
# the path starts at package.json
direct_url: sqlite:./dev.db
```

Why a local file:

- The type check reads a `sqlite:` URL, so a `DATABASE_URL` with your `libsql://` URL fails it. A `direct_url` wins over `DATABASE_URL`.
- In development, your app can open the same file with no auth token: `createClient({ url: "file:dev.db" })`.
- In CI, [run your migrations into the file](https://reylo.dev/docs/deployment#sqlite) before the type check. The job doesn't need a Turso token.

## Migrations

Run [Reylo Migrate](https://reylo.dev/docs/migrate) on Turso Cloud with your database's URL. Put its auth token in `authToken`:

```sh
npx reylo migrate deploy --url "libsql://app-acme.turso.io?authToken=$TURSO_AUTH_TOKEN"
```

To make a token, run `turso db tokens create app`. Keep `direct_url` on your local file for the type check and `reylo migrate dev`. To reach Turso Cloud, pass `--url`:

`.github/workflows/deploy.yml`:

```yaml
steps:
  # ...
  - run: npx reylo migrate deploy --url "$TURSO_DATABASE_URL?authToken=$TURSO_AUTH_TOKEN"
    env:
      TURSO_DATABASE_URL: ${{ secrets.TURSO_DATABASE_URL }}
      TURSO_AUTH_TOKEN: ${{ secrets.TURSO_AUTH_TOKEN }}
```

Migrations on Turso:

- Every `reylo migrate` and `reylo db` command works on Turso Cloud and on any libSQL server, with the same URLs as `@libsql/client`. For a server without TLS, add `?tls=0` to a `libsql://` URL.
- From code, pass the same URL: `migrate({ url })` ([API](https://reylo.dev/docs/migrate/usage#api)).
- On Turso's own engine, pass the connection: `migrate(db)` ([below](https://reylo.dev/docs/turso#turso-engine)).
- Shadow databases are in memory, on libSQL's own engine as Turso Cloud runs it. They have Turso Cloud's extra functions, such as `uuid4` and `regexp_like`.
- Migrations can use libSQL's own SQL, such as a vector index or `alter table … alter column`. Every command then opens your local file on libSQL's engine too.
- Tables named `__turso_internal_…` belong to Turso's engine. Reylo leaves them out of `schema.sql` and every plan. It keeps them in step when a table changes.
- Each migration runs in one transaction with its history row. Two runs on one machine take turns. On Turso Cloud and any `libsql://` server, a run from a second machine is refused, with nothing changed.
- On a `libsql://` server, schema and history commands add a row to `__reylo_migrations_lock`, and clear it on exit. A crash, a Ctrl-C, or a cancelled CI job leaves that row behind. Once nothing else is running, free the database with [`reylo migrate release`](https://reylo.dev/docs/migrate/cli#release).

## SQLite version

The SQLite in `@libsql/client` is 3.45.1. Reylo's is 3.54. With `@libsql/client` in your `package.json`, the type check also runs each query on the older one:

`package.json`:

```json
{
  "dependencies": {
    "@libsql/client": "^0.18.0"
  }
}
```

If it refuses a query, you get a type error with its own message:

```text
queries/user_settings.sql(1,12): error reylo6: @libsql/client runs SQLite 3.45.1, which refuses this statement: no such function: json_pretty
```

It refuses [newer functions](https://reylo.dev/docs/sqlite#functions), such as `json_pretty` and two-argument `iif`.

## Vectors

Reylo types libSQL's vector SQL. Declare a vector column, index it with `libsql_vector_idx`, and search it with `vector_top_k`:

`main.ts`:

```ts
import { createClient } from "@libsql/client";
import { reylo } from "reylo/adapters/libsql";
import addDoc from "./add_doc.sql";
import nearestDocs from "./nearest_docs.sql";

const db = reylo(createClient({ url: "file:dev.db" }));

await db.run(addDoc, { title: "Ada", embedding: "[0.1,0.2,0.3]" });
const docs = await db.run(nearestDocs, { q: "[0.1,0.2,0.3]" });
```

`nearest_docs.sql`:

```sql
select docs.id, docs.title
from vector_top_k('docs_emb', vector32(:q), 5) as top
join docs on docs.id = top.id
```

`add_doc.sql`:

```sql
insert into docs (title, emb) values (:title, vector32(:embedding))
```

About vectors:

- A vector parameter takes the vector's text, such as `'[0.1,0.2,0.3]'`. The count of `vector_top_k` takes an integer.
- Each row of `vector_top_k` is the `id` of a row in the indexed table. That's its rowid, or its primary key in a `WITHOUT ROWID` table.
- A distance is `number | null`. It's `NULL` if it can't be computed, as for a vector of zeros.
- A vector function fails on a `NULL` vector. Most SQLite functions return `NULL`. To leave out rows without a vector, use `where emb is not null`.
- A vector column is typed as a `BLOB`, so `.run()` returns a vector as a `Uint8Array`. For its text, use `vector_extract(emb)`. The column can't be in a `STRICT` table, since libSQL refuses vector types there.
- A driver whose SQLite has no vectors, such as `better-sqlite3`, refuses these queries in the type check. Turso's own engine can't open a schema with a vector index, so the type check skips it for such a schema.
- Statements with `alter table … alter column` type-check and return nothing.

## Extensions

Reylo types the functions of the sqlean extensions Turso Cloud loads: uuid, crypto, fuzzy, math, stats, text, and regexp.

`main.ts`:

```ts
import { createClient } from "@libsql/client";
import { reylo } from "reylo/adapters/libsql";
import similarUsers from "./similar_users.sql";

const db = reylo(createClient({
  url: process.env.TURSO_DATABASE_URL!, // libsql://…
  authToken: process.env.TURSO_AUTH_TOKEN,
}));

const users = await db.run(similarUsers, { name: "Ada" });
```

`similar_users.sql`:

```sql
select id, name, levenshtein(name, :name) as distance
from users
where regexp_like(name, '^[A-Z]')
order by distance
limit 5
```

Where these functions run:

- They run on Turso Cloud and any libSQL server. The SQLite in `@libsql/client` has none of them. A query that calls one passes the type check, but fails on a local `file:` database.
- Another driver in your `package.json`, such as `better-sqlite3`, refuses them in the type check.
- Turso Cloud's `soundex` returns `NULL` for `NULL`. If `x` may be `NULL`, `soundex(x)` is `string | null`.

## Turso's own engine (preview)

Turso's own engine, `@tursodatabase/database`, runs in your process on a database file. Pass the connection from `connect()`:

`main.ts`:

```ts
import { connect } from "@tursodatabase/database";
import { reylo } from "reylo/adapters/turso";
import addUser from "./add_user.sql";
import findUser from "./find_user.sql";

const db = reylo(await connect("dev.db"));
const user = await db.run(findUser, { id: 1 });

// both inserts land, or neither
await db.transaction(async (tx) => {
  await tx.run(addUser, { name: "Ada" });
  await tx.run(addUser, { name: "Grace" });
});
```

About the engine:

- The synchronous `Database` from `@tursodatabase/database/compat` uses [`reylo/adapters/better-sqlite3`](https://reylo.dev/docs/sqlite#better-sqlite3). Its methods return results directly, not a promise.
- From 0.7 on, run several queries in one request with [`.batch()`](https://reylo.dev/docs/typescript/api#batch). Drizzle over Turso works too.
- The type check reads the same file, through `direct_url` as above.
- With `@tursodatabase/database` in your `package.json`, the type check also runs each query on Turso's engine. It skips a schema with an FTS5 table or a vector index. The engine can't open one.
- From 0.8 on, its errors have no code. With [`.try()`](https://reylo.dev/docs/typescript/api#try), `code` is `undefined`, and only `message` names the failure.
- An integer past 2^53 comes back exact.

Run your migrations on the app's own connection, before it serves requests:

`main.ts`:

```ts
import { connect } from "@tursodatabase/database";
import { migrate } from "reylo";

const db = await connect("app.db");
const ran = await migrate(db);
```

This runs the same deploy as the command line. It applies each pending migration in a transaction, with its `__reylo_migrations` row. If it finds a draft, an edited migration, or a database changed by hand since the last deploy, it rejects and runs nothing. On Turso's engine, it also rejects any migration that turns foreign keys on. Turso applies that pragma inside the transaction, where dropping a referenced table can cascade to other rows.

With `@tursodatabase/database` in your `package.json`, Reylo also types the SQL of Turso's own engine. Index a table with `using fts`, and search it with `fts_match`:

```sql
create index docs_fts on docs using fts (title, body);

select id, title, fts_score(title, body, :q) as score
from docs
where fts_match(title, body, :q)
order by score desc
```

About its SQL:

- The type check can read a file with a full-text index, though SQLite can't make one.
- A full-text index can go in `schema.sql` and in migrations. Reylo Migrate then runs on your file, and on its shadow databases, through your project's `@tursodatabase/database`. It loads that package in the Node that runs `npx reylo`, or else `node` on your `PATH`.
- In a Go, Rust or Python project, Reylo Migrate runs the Turso version in your `go.mod`, `Cargo.lock`, `uv.lock` or `poetry.lock`. It downloads the shared library Turso publishes for that version once, and checks it against Go's checksum database. Turso's library has full-text search after 0.9.0-pre.9. There's none for Alpine or for Windows on Arm.
- On Turso's engine, `uuid4()` and `uuid7()` return a `Uint8Array`. On Turso Cloud, they return a string. With both drivers in your `package.json`, they're `unknown`. For a string on Turso's engine, call `uuid4_str()` or `uuid7_str()`.
- A time from a time function, such as `time_now()`, is a `Uint8Array`. A duration is a number of nanoseconds.
- For a pattern it can't compile, `regexp` returns `NULL` on Turso's engine. So a match there is `boolean | null`.
- Another driver in your `package.json`, such as `better-sqlite3`, refuses these functions in the type check.
