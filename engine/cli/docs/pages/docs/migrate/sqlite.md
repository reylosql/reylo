# SQLite

> SQL-first SQLite migrations with foreign-key-safe 12-step table rebuilds, STRICT and WITHOUT ROWID tables, FTS5, in-memory shadows, Turso, D1, and Durable Objects.

[Reylo Migrate](https://reylo.dev/docs/migrate) is a standalone CLI. It diffs your SQLite `schema.sql` into plain SQL migrations, with no Node or TypeScript:

What it does on SQLite (see the [tool comparison](https://reylo.dev/docs/migrate/compare)):

- **Foreign-key-safe table rebuilds.** Keeps a table's `rowid`, `sqlite_sequence`, and triggers. Rebuilds its indexes, its views, and the tables that reference it too, even with `foreign_keys = ON`.
- **Triggers, views, and FTS5.** Diffs triggers, views, and FTS4 and FTS5 virtual tables. Also tracks `STRICT` and `WITHOUT ROWID` tables, generated columns, and partial or expression indexes. Deploys take the lock first, with `BEGIN IMMEDIATE`.
- **In-memory shadows and drift checks.** Runs shadow checks in memory, with no extra server. Catches schema drift, refuses a drop you haven't named, and counts the rows a deploy would drop.
- **Local files, Turso, and Cloudflare.** Migrates local files, Turso Cloud, and Cloudflare D1 from the same schema. Durable Objects migrate themselves, from their constructor.

Supported setups:

| | |
| --- | --- |
| Install | Standalone native binary (Homebrew, curl, PowerShell, Scoop, or npm) |
| SQLite engine | Bundled SQLite 3.54; libSQL for Turso Cloud, and Turso's own engine |
| Connection | A `sqlite:./app.db` URL in `DATABASE_URL` or [`direct_url`](https://reylo.dev/docs/configuration#direct_url), or `libsql://…` for Turso Cloud |
| Shadow databases | In memory, with no extra server or permissions |
| Hosted and edge | Turso Cloud, Cloudflare D1, and Cloudflare Durable Objects |
| Programmatic API | Optional. Call `migrate(db)` to run inside your JS/TS app through WebAssembly (`better-sqlite3`, `node:sqlite`, `bun:sqlite`, `@tursodatabase/database`), or `migrate(ctx.storage)` on Durable Objects |
| Query typing | Optional TypeScript type inference from `.sql` files ([SQLite queries](https://reylo.dev/docs/sqlite)) |

## Quick start

Install the `reylo` binary:

**Homebrew**:

```bash
brew install reylosql/tap/reylo
```

**curl**:

```bash
curl -fsSL https://reylo.dev/install.sh | sh
```

**PowerShell**:

```powershell
irm https://reylo.dev/install.ps1 | iex
```

**Scoop**:

```bash
scoop bucket add reylo https://github.com/reylosql/scoop-bucket
scoop install reylo
```

**npm**:

```bash
npm install --global reylo
```

Point `DATABASE_URL` or [`direct_url`](https://reylo.dev/docs/configuration#direct_url) at your local SQLite file:

`.reylo.yaml`:

```yaml
# relative to .reylo.yaml
direct_url: sqlite:./app.db
```

Start your migrations from your database:

```terminal
$ reylo migrate init
✓ Initialized reylo/ from sqlite:./app.db
  reylo/
  ├── schema.sql          this database's schema
  ├── migrations/
  │   └── init.sql        same schema, recorded as run here
  └── reylo.lock          the order the migrations run in
```

Edit `reylo/schema.sql` to change your schema:

`reylo/schema.sql`:

```sql
create table users (
  id integer primary key,
  email text not null unique -- [!code --]
  email text not null unique, -- [!code ++]
  bio text -- [!code ++]
) strict;
```

Generate the migration:

```terminal
$ reylo migrate new add_bio
✓ Wrote reylo/migrations/20261104140347_add_bio.sql
  + column users.bio
```

The file is plain SQL. Edit it if you need to:

`reylo/migrations/20261104140347_add_bio.sql`:

```sql
alter table users add column bio text;
```

Apply it to your development database and update the lockfile:

```terminal
$ reylo migrate dev
Applying to sqlite:./app.db
  ✓ 20261104140347_add_bio.sql  applied · 2 ms
✓ Wrote reylo/reylo.lock
```

Commit `reylo/` and deploy to production:

```terminal
$ reylo migrate deploy --url sqlite:./prod.db
Applying to sqlite:./prod.db
  ✓ 20261104140347_add_bio.sql  applied · 3 ms
✓ Applied 1 migration
```

## Table rebuilds

SQLite's `ALTER TABLE` can only rename a table, rename a column, add a simple column, or drop an unreferenced one. For every other change to a table, Reylo Migrate writes a table rebuild.

### Automatic rebuilds

These changes rebuild the table:

- Adding or changing `CHECK`, `UNIQUE`, and `FOREIGN KEY` constraints
- Changing a table's `PRIMARY KEY`
- Changing a column's type, nullability, or default value
- Adding a `STORED` generated column, a unique column, or a non-constant default
- Toggling `STRICT` or `WITHOUT ROWID`
- Dropping a column referenced by a table constraint or generated column
- Adding or dropping a column named `rowid`, `_rowid_`, or `oid`
- Renaming a column to or from `rowid`, `_rowid_`, or `oid`

Add a `CHECK` constraint and turn on `STRICT` in `reylo/schema.sql`:

`reylo/schema.sql`:

```sql
create table orders (
  id integer primary key,
  total_cents integer not null -- [!code --]
  total_cents integer not null check (total_cents >= 0) -- [!code ++]
); -- [!code --]
) strict; -- [!code ++]

create index orders_total_idx on orders (total_cents);
```

Reylo Migrate writes the whole rebuild, and recreates every index, trigger, and view that depends on the table:

`reylo/migrations/20261104150000_strict_orders.sql`:

```sql
create table new_orders (
  id integer primary key,
  total_cents integer not null check (total_cents >= 0)
) strict;
insert into new_orders (id, total_cents) select id, total_cents from orders;
drop table orders;
alter table new_orders rename to orders;
create index orders_total_idx on orders (total_cents);
```

A rebuild keeps the hidden `rowid` values of a table without an `INTEGER PRIMARY KEY`. On an `AUTOINCREMENT` table, it copies the `sqlite_sequence` counter, so IDs never repeat.

SQLite 3.54 and later refuse to change a `rowid`, `_rowid_`, or `oid` column in place. No setting allows it, so an older history with such a change fails when Reylo replays it on a shadow database. To squash that history, move `reylo/` aside and start again from a database at the current schema:

```bash
# move reylo/ aside first; init refuses while schema.sql, migrations, or reylo.lock exist
mv reylo reylo-old
reylo migrate init --url <url>

# record the new history on each other deployed database already at that schema
reylo migrate history push --url <other-url>
```

The `init` command writes `schema.sql`, `init.sql`, and `reylo.lock` from the schema alone, and records `init.sql` on that database. Put seed rows a fresh install needs in their own migration. A deployed database may run it at the next deploy, so skip existing rows. For example, `insert or ignore` skips a row whose unique key is taken.

Reset the history the same way if an older migration contains a NUL byte or an unbound parameter.

- **Pending migrations and schema SQL.** Reylo refuses NUL bytes and unbound SQLite parameters before it applies a migration or checks `schema.sql`. That goes for the CLI, app clients, and Durable Objects. Write literal values or `NULL` instead.
- **Already-applied migrations.** Don't edit or rerun one in place. Replaying it fails. Inspect the affected rows, and restore from a backup first if you need to. Then reset the history with the `init` and `history push` steps above. If the live schema is empty, `init` writes no `init.sql`, so run `history push` on that source database too. Keep pending files and seed rows separately. The `init` command records only the schema, and repairs no data.
- **Durable Objects.** The CLI's `init` and `history push` don't work on a Durable Object, and `migrate()` skips a migration the object already ran, if its history row matches. Edit the SQL for new or lagging objects, but keep `reylo.lock`, the file names, and their order. Refresh the checksums on a new, throwaway file:

  ```bash
  reylo migrate dev \
    --url sqlite:./fresh-recovery.db
  ```

  Commit the files and the lock, then rebuild. Only objects that already applied the migration need their history fixed. Verify the schema and repair the data first. Then update `__reylo_migrations` once, before `migrate()`, inside `ctx.storage.transactionSync`. Check that `__reylo_migrations` exists, bind values, and replace `sql` only where `name` and the old `sql` both match. Never overwrite history without that check, and never rerun the applied statement.

### Foreign keys and referencing tables

With `PRAGMA foreign_keys = ON`, dropping a referenced table deletes its rows and fires cascading actions. To keep your rows, Reylo rebuilds the referencing tables together with the parent.

Add a `CHECK` constraint to a parent table referenced with `ON DELETE CASCADE`:

`reylo/schema.sql`:

```sql
create table users (
  id integer primary key,
  name text not null,
  age integer not null -- [!code --]
  age integer not null check (age >= 0) -- [!code ++]
);

create table posts (
  id integer primary key,
  user_id integer not null references users (id) on delete cascade
);
```

Reylo creates both scratch tables and copies parents before children. It drops children first and renames both back:

`reylo/migrations/20261104151000_check_user_age.sql`:

```sql
create table new_users (id integer primary key, name text not null, age integer not null check (age >= 0));
create table new_posts (id integer primary key, user_id integer not null references new_users (id) on delete cascade);
insert into new_users (id, name, age) select id, name, age from users;
insert into new_posts (id, user_id) select id, user_id from posts;
drop table posts;
drop table users;
alter table new_users rename to users;
alter table new_posts rename to posts;
```

This order keeps every row, even where `PRAGMA foreign_keys = ON` can't be turned off, as on Cloudflare Durable Objects. If rebuilt tables reference each other in a cycle, Reylo adds `pragma defer_foreign_keys = on;`, so checks wait for the commit. It does the same if a table you remove still references a rebuilt one with a key that would block the drop. It then drops both together.

### Lossy type changes

Most column type changes lose nothing on SQLite. Only changing a `TEXT`, `BLOB`, or untyped column to a numeric type loses values.

Changing `users.code` from `text` to `integer` is refused until you confirm with `--drop`:

```terminal
$ reylo migrate new numeric_code
✗ Column users.code changes from text to integer, which stores text that reads as a number as that number ('007' becomes 7)
  To accept that:
    reylo migrate new numeric_code --drop users.code

Nothing was changed.
```

Column drops, table drops, and ambiguous renames take the usual [`--drop`](https://reylo.dev/docs/migrate/usage#drops) and [`--rename`](https://reylo.dev/docs/migrate/usage#column-renames) flags. SQLite never asks for `--blocking`.

## Schema `schema.sql`

Declare your whole database in `reylo/schema.sql`. Reylo Migrate compares and migrates:

- Tables, columns, and primary keys
- Column and table constraints including `UNIQUE`, `CHECK`, and `FOREIGN KEY`
- Table options including `STRICT`, `WITHOUT ROWID`, and `AUTOINCREMENT`
- Generated columns, both `VIRTUAL` and `STORED`
- Indexes with `UNIQUE`, partial `WHERE`, and expression keys
- Views and triggers
- Virtual tables, including external-content FTS4 and FTS5 indexes
- Database pragmas `user_version` and `application_id` when declared

### Strict and rowid options

Declare `STRICT` tables, `WITHOUT ROWID` tables, or both together in `schema.sql`:

`reylo/schema.sql`:

```sql
create table users (
  id integer primary key,
  email text not null unique,
  role text not null check (role in ('admin', 'member'))
) strict;

create table settings (
  key text primary key,
  value text not null
) strict, without rowid;
```

Changing `STRICT` or `WITHOUT ROWID` on an existing table rebuilds it.

### Generated columns and indexes

Declare generated columns, `VIRTUAL` or `STORED`, and partial and expression indexes:

`reylo/schema.sql`:

```sql
create table line_items (
  id integer primary key,
  price_cents integer not null,
  qty integer not null,
  total_cents integer generated always as (price_cents * qty) stored
) strict;

create unique index users_email_lower on users (lower(email));
create index users_admins on users (id) where role = 'admin';
```

A table rebuild leaves generated columns out of its `insert … select`. SQLite computes them again.

### Views, triggers, and virtual tables

Declare views, triggers, and full-text virtual tables beside your tables:

`reylo/schema.sql`:

```sql
create table notes (
  id integer primary key,
  body text not null
) strict;

create view long_notes as
  select id, body from notes where length(body) > 200;

create virtual table notes_fts using fts5(
  body,
  content='notes',
  content_rowid='id'
);

create trigger notes_ai after insert on notes begin
  insert into notes_fts (rowid, body) values (new.id, new.body);
end;
```

Recreating an external-content FTS4 or FTS5 table (`content='notes'`) drops no source rows. When Reylo creates or changes the index, it adds `insert into notes_fts (notes_fts) values ('rebuild');`. It adds the same statement when a rebuild of `notes` changes indexed columns or keys.

Standalone virtual tables and contentless FTS tables (`content=''`) hold their own data. Changing one drops and recreates it, so Reylo refuses until you pass `--drop`. Reylo ignores internal shadow tables, like `notes_fts_data` and `notes_fts_idx`.

### Ignored tables

Reylo Migrate ignores these in every comparison, diff, and wipe:

| Tool or platform | Ignored objects |
| --- | --- |
| SQLite | `sqlite_*` internal tables, including `sqlite_sequence` |
| Litestream | `_litestream_seq` and `_litestream_lock` |
| Cloudflare D1 and Durable Objects | `_cf_*` tables inside Cloudflare runtime files |
| Turso engine and libSQL | `__turso_internal_*` tables, `using backing_btree` indexes, and libSQL vector shadow tables |
| Wrangler and other tools | `d1_migrations`, custom `migrations_table` tables, and other migration tools' history tables |

To ignore other tables, list them under [`migrate.exclude`](https://reylo.dev/docs/configuration#migrateexclude) in `.reylo.yaml`.

## Transactions, locking, and shadows

Migrations run in write transactions. Reylo tests pending changes on in-memory shadow databases.

### Write locking and foreign keys

Each migration applies together with its `__reylo_migrations` history row, or not at all:

- **Write locking.** Every transaction opens with `BEGIN IMMEDIATE` and retries on `SQLITE_BUSY` for up to ten minutes.
- **Foreign key checks.** A standard run turns `PRAGMA foreign_keys` off outside the transaction. It checks rows with `PRAGMA foreign_key_check` before the commit, then restores your setting.
- **Atomic rollbacks.** A failing statement or a foreign key violation rolls back both the schema change and its history row.
- **Concurrent runs.** CLI runs on one machine take turns through a lock file. Apps that start together check `__reylo_migrations` again under the write lock, so each migration runs once.

### In-memory shadow databases

Commands like `reylo migrate new`, `reylo migrate dev`, and `reylo migrate deploy --dry-run` open shadow databases in memory. They need no extra server, cleanup, or permissions.

Run `--dry-run` in CI before deploying:

```terminal
$ reylo migrate deploy --dry-run --url sqlite:./prod.db
✓ This database matches its migrations
✓ The migrations match reylo/schema.sql
✓ Tested 1 pending migration:
    · 20261104140347_add_bio.sql
```

A dry run compares your database's schema with its replayed history, and checks `reylo/schema.sql` and `reylo.lock`. It also counts the live rows in any table or column a pending migration drops.

To check your code against the schema the deploy leaves, put a build or type-check command after `--`:

```sh
reylo migrate deploy --dry-run -- next build
```

Reylo copies the in-memory shadow, with the migrations applied, to a temporary file for your command, then removes it.

### Rollback-safe deploys

If a database already ran newer migrations than your current build's lockfile, `deploy` warns and runs nothing:

```terminal
$ reylo migrate deploy
! This database ran a migration these files don't have (20261201110000_add_bio.sql), so nothing will run
```

So an older release still starts during a rollback. A split history or an edited migration is still refused.

### SQLite configuration

To read your schema from a command instead of `reylo/schema.sql`, set [`migrate.schema`](https://reylo.dev/docs/configuration#migrateschema) in `.reylo.yaml`:

`.reylo.yaml`:

```yaml
migrate:
  schema: $(cat schema/tables.sql schema/views.sql)
```

To leave tables or views out of every comparison and wipe, list them under [`migrate.exclude`](https://reylo.dev/docs/configuration#migrateexclude):

`.reylo.yaml`:

```yaml
migrate:
  exclude:
    tables: [sync_state, cache_*]
```

On SQLite, `migrate.exclude` only takes `tables`. It matches tables, views, and virtual shadow tables. Listing `triggers` is refused. Table rebuilds drop and recreate triggers, so Reylo must track every one.

## Programmatic API (preview)

Run your locked migrations from your TypeScript code as your app starts.

### In-process WebAssembly deploys

Pass your app's connection to `migrate(db)` to run the deploy inside your app, through WebAssembly:

**better-sqlite3**:

```ts
import Database from "better-sqlite3";
import { migrate } from "reylo";

const db = new Database("app.db");
const ran = await migrate(db);
```

**node:sqlite**:

```ts
import { DatabaseSync } from "node:sqlite";
import { migrate } from "reylo";

const db = new DatabaseSync("app.db");
const ran = await migrate(db);
```

**bun:sqlite**:

```ts
import { Database } from "bun:sqlite";
import { migrate } from "reylo";

const db = new Database("app.db");
const ran = await migrate(db);
```

**@tursodatabase/database**:

```ts
import { connect } from "@tursodatabase/database";
import { migrate } from "reylo";

const db = await connect("app.db");
const ran = await migrate(db);
```

It runs on Node, Bun, and Deno, without the `reylo` binary. It also takes `@tursodatabase/database/compat`. It resolves to the names of the migrations it applied.

### Bundler integration

When you call `migrate(db)` or `migrate(ctx.storage)`, Reylo's bundler plugins embed your locked migrations in your app's bundle:

`vite.config.ts`:

```ts
import { defineConfig } from "vite";
import reylo from "reylo/vite";

export default defineConfig({
  plugins: [reylo()],
});
```

Each supported bundler has a Reylo plugin:

| Bundler | Plugin |
| --- | --- |
| Vite | `reylo()` from `reylo/vite` |
| Rollup | `reylo()` from `reylo/rollup` |
| Rolldown | `reylo()` from `reylo/rolldown` |
| esbuild | `reylo()` from `reylo/esbuild` |
| Bun | `reylo()` from `reylo/bun` |
| Next.js | `withReylo()` from `reylo/next` |
| webpack and Rspack | `rule()` from `reylo/webpack` |

Unbundled apps read `reylo/` from disk at startup.

### CLI-backed deploys

To run the `reylo` CLI instead, call `migrate()` or `migrate({ url })`:

`deploy.ts`:

```ts
import { migrate } from "reylo";

// runs reylo migrate deploy against direct_url
await migrate();

// or target another SQLite file or Turso Cloud libsql:// URL
await migrate({ url: process.env.TURSO_DATABASE_URL });
```

These read `reylo/` from disk. They need `reylo` and its platform's binary package beside your app.

## Turso, D1, and Durable Objects

Reylo Migrate also works on Cloudflare Durable Objects, Cloudflare D1, and Turso.

### Cloudflare Durable Objects

Pass `ctx.storage` to `migrate()` inside your Durable Object constructor:

`board.ts`:

```ts
import { DurableObject } from "cloudflare:workers";
import { migrate } from "reylo";

export class Board extends DurableObject {
  constructor(ctx: DurableObjectState, env: Env) {
    super(ctx, env);
    migrate(ctx.storage);
  }
}
```

On [Durable Objects](https://reylo.dev/docs/durable-objects#migrations), it runs synchronously and returns the names of the migrations it applied. Reylo's Vite and esbuild plugins bundle your locked migrations. Rebuilding a table also rebuilds the tables that reference it.

### Cloudflare D1

Generate migrations with `reylo migrate new` and point Wrangler's `migrations_dir` at `reylo/migrations`:

`wrangler.jsonc`:

```jsonc
{
  // ...
  "d1_databases": [
    { "binding": "DB", "database_name": "app", "migrations_dir": "reylo/migrations" }
  ]
}
```

Apply them with Wrangler:

```sh
wrangler d1 migrations apply DB --remote
```

Reylo ignores the `d1_migrations` and `_cf_*` tables when it compares schemas. On an existing D1 database, record `init.sql` in `d1_migrations` before the first [Wrangler deploy](https://reylo.dev/docs/d1#migrations).

### Turso Cloud and Turso's engine

Deploy directly to Turso Cloud over its `libsql://` URL:

```sh
npx reylo migrate deploy --url "libsql://app-acme.turso.io?authToken=$TURSO_AUTH_TOKEN"
```

On Turso Cloud, or with libSQL-only SQL, shadows run in memory on libSQL's own engine. That SQL includes vector indexes and `alter table … alter column`.

With `@tursodatabase/database` and `using fts` indexes, shadows run on the [Turso engine](https://reylo.dev/docs/turso#migrations) you installed. Deploy as your app starts, with `await migrate(db)`.
