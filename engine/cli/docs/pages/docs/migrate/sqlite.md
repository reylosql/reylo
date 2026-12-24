# SQLite

> SQL-first SQLite migrations with foreign-key-safe 12-step table rebuilds, STRICT and WITHOUT ROWID tables, FTS5, in-memory shadows, Turso, D1, and Durable Objects.

[Reylo Migrate](https://reylo.dev/docs/migrate) is a standalone native CLI that diffs your SQLite `schema.sql` into plain SQL migrations, with no Node or TypeScript required:

What it handles for SQLite (see the [tool comparison](https://reylo.dev/docs/migrate/compare)):

- **Foreign-key-safe 12-step table rebuilds.** Rebuilds tables while keeping `rowid`, `sqlite_sequence`, and triggers intact. Dependent indexes, views, and referencing child tables rebuild together even with `foreign_keys = ON`.
- **Triggers, views, and FTS5.** Tracks `STRICT` and `WITHOUT ROWID` tables alongside generated columns and partial or expression indexes. Diffs triggers, views, and FTS4/FTS5 virtual tables. Deploys lock upfront with `BEGIN IMMEDIATE`.
- **In-memory shadows and drift checks.** Runs shadow checks in memory with no extra server required. Catches schema drift, refuses silent drops, and reports dropped-row counts before deploy.
- **Local files, Turso, and Cloudflare.** Migrates local SQLite files, Turso Cloud, and Cloudflare D1 from the same schema. Also supports self-migrating Cloudflare Durable Objects via WebAssembly.

Supported setups:

| | |
| --- | --- |
| Install | Standalone native binary (Homebrew, curl, PowerShell, Scoop, or npm) |
| SQLite engine | Bundled SQLite 3.54; libSQL for Turso Cloud, and Turso's own engine |
| Connection | A `sqlite:./app.db` URL in `DATABASE_URL` or [`direct_url`](https://reylo.dev/docs/configuration#direct_url), or `libsql://…` for Turso Cloud |
| Shadow databases | In memory, needing no extra servers or permissions |
| Hosted and edge | Turso Cloud, Cloudflare D1, and Cloudflare Durable Objects |
| Programmatic API | Optional in-process WebAssembly `migrate(db)` for JS/TS (`better-sqlite3`, `node:sqlite`, `bun:sqlite`, `@tursodatabase/database`), plus `migrate(ctx.storage)` on Durable Objects |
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

Initialize migrations from your database:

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

Inspect or edit the plain SQL file directly:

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

SQLite's `ALTER TABLE` supports only adding simple columns, dropping unreferenced columns, and renaming columns. For every other change, Reylo Migrate writes the table rebuild for you.

### Automatic rebuilds

These changes trigger a table rebuild on SQLite:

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

Reylo Migrate generates the full rebuild and recreates every dependent index, trigger, and view:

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

Rebuilds also preserve hidden `rowid` values on tables without an `INTEGER PRIMARY KEY`. On `AUTOINCREMENT` tables, Reylo copies the table's `sqlite_sequence` counter so IDs never repeat.

SQLite 3.54 and later refuse in-place changes to `rowid`, `_rowid_`, or `oid` columns. No setting allows them, so an older history holding one fails when Reylo replays it on a shadow database. To squash that history, move `reylo/` aside and re-initialize from a database at the current schema:

```bash
# move reylo/ aside first; init refuses while schema.sql, migrations, or reylo.lock exist
mv reylo reylo-old
reylo migrate init --url <url>

# record the new history on each other deployed database already at that schema
reylo migrate history push --url <other-url>
```

The `init` command writes `schema.sql`, `init.sql`, and `reylo.lock` from the schema alone. It also records `init.sql` on that database. Put any seed rows a fresh install needs in a migration of their own. A deployed database may run it at the next deploy, so skip existing rows. For example, `insert or ignore` skips a row whose unique key is taken.

The same history reset applies if an older migration contains an embedded NUL byte or an unbound parameter.

- **Pending migrations and schema SQL.** Reylo refuses embedded NUL bytes and unbound SQLite parameters before applying migrations or checking `schema.sql`. This applies to CLI commands, app clients, and Durable Objects. Write literal values or explicit `NULL` instead.
- **Already-applied migrations.** Do not edit or rerun an applied migration in place. Replaying it fails, so inspect affected rows and restore from backup first if needed. Then use the `init` and `history push` steps above to reset the history. If the live schema is empty, `init` writes no `init.sql`, so run `history push` on that source database too. Keep pending files and seed rows separately, since `init` records only the schema and repairs no data.
- **Durable Objects.** CLI `init` and `history push` do not apply to Durable Objects, and `migrate()` skips already-applied matching rows. Keep `reylo.lock`, file names, and order when editing the SQL for new or lagging objects. Refresh checksums on a new disposable file:

  ```bash
  reylo migrate dev \
    --url sqlite:./fresh-recovery.db
  ```

  Commit the files and lock, then rebuild. Only already-applied objects need history reconciliation. Verify the schema and repair data separately first, then update `__reylo_migrations` once before `migrate()` inside `ctx.storage.transactionSync`. Check that `__reylo_migrations` exists, bind values, and replace `sql` only when `name` and the old `sql` both match. Never blindly overwrite history or rerun the applied statement.

### Foreign keys and referencing tables

Dropping a referenced table while `PRAGMA foreign_keys = ON` deletes its rows and fires cascading actions. To keep those rows, Reylo rebuilds referencing tables alongside the rebuilt parent. In Reylo 0.13 and earlier, a migration that also removes a table [can still delete rows](https://reylo.dev/docs/d1#migrations).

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

This order keeps every row even where `PRAGMA foreign_keys = ON` cannot be disabled, such as Cloudflare Durable Objects. When rebuilt tables reference each other in a cycle, Reylo adds `pragma defer_foreign_keys = on;` so checks wait for commit.

### Lossy type changes

SQLite's flexible typing keeps most column type changes lossless. Only changing `TEXT`, `BLOB`, or untyped columns to a numeric type loses values.

Changing `users.code` from `text` to `integer` is refused until you confirm with `--drop`:

```terminal
$ reylo migrate new numeric_code
✗ Column users.code changes from text to integer, which stores text that reads as a number as that number ('007' becomes 7)
  To accept that:
    reylo migrate new numeric_code --drop users.code

Nothing was changed.
```

Column drops, table drops, and ambiguous renames follow the standard [`--drop`](https://reylo.dev/docs/migrate/usage#drops) and [`--rename`](https://reylo.dev/docs/migrate/usage#column-renames) flags. SQLite never asks for `--blocking`.

## Schema `schema.sql`

Model your entire SQLite database in `reylo/schema.sql`. Reylo Migrate compares and migrates:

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

Toggling `STRICT` or `WITHOUT ROWID` on an existing table triggers a table rebuild.

### Generated columns and indexes

Use `VIRTUAL` and `STORED` generated columns beside partial and expression indexes:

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

Table rebuilds skip generated columns in `insert … select` statements, letting SQLite recompute every value.

### Views, triggers, and virtual tables

Declare views, triggers, and full-text virtual tables alongside your base tables:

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

External-content FTS4 and FTS5 tables (`content='notes'`) recreate without dropping source rows. Reylo appends `insert into notes_fts (notes_fts) values ('rebuild');` when creating or changing the index. It also appends that statement when a rebuild of `notes` changes indexed columns or keys.

Standalone virtual tables and contentless FTS tables (`content=''`) hold their own data. Changing one drops and recreates it, so Reylo refuses until you pass `--drop`. Internal shadow tables like `notes_fts_data` and `notes_fts_idx` are ignored automatically.

### Ignored tables

Reylo Migrate ignores internal and platform-managed tables in every comparison, diff, and wipe:

| Tool or platform | Ignored objects |
| --- | --- |
| SQLite | `sqlite_*` internal tables, including `sqlite_sequence` |
| Litestream | `_litestream_seq` and `_litestream_lock` |
| Cloudflare D1 and Durable Objects | `_cf_*` tables inside Cloudflare runtime files |
| Turso engine and libSQL | `__turso_internal_*` tables, `using backing_btree` indexes, and libSQL vector shadow tables |
| Wrangler and other tools | `d1_migrations`, custom `migrations_table` tables, and other migration tools' history tables |

Add custom ignored tables under [`migrate.exclude`](https://reylo.dev/docs/configuration#migrateexclude) in `.reylo.yaml`.

## Transactions, locking, and shadows

SQLite migrations run inside write transactions and test pending changes against in-memory shadow databases.

### Write locking and foreign keys

Each SQLite migration applies atomically with its `__reylo_migrations` history row:

- **Write locking.** Every transaction opens with `BEGIN IMMEDIATE` and retries on `SQLITE_BUSY` for up to ten minutes.
- **Foreign key checks.** Standard runs turn `PRAGMA foreign_keys` off outside the transaction, verify rows with `PRAGMA foreign_key_check` before commit, and restore the prior setting afterward.
- **Atomic rollbacks.** Any failing statement or foreign key violation rolls back both the schema change and its history row.
- **Concurrent runs.** CLI runs on one machine coordinate with a lock file. Concurrent app starts re-check `__reylo_migrations` under the write lock so each migration runs once.

### In-memory shadow databases

Commands like `reylo migrate new`, `reylo migrate dev`, and `reylo migrate deploy --dry-run` open shadow databases in memory. They need no extra server, no disk cleanup, and no extra database permissions.

Run `--dry-run` in CI before deploying:

```terminal
$ reylo migrate deploy --dry-run --url sqlite:./prod.db
✓ This database matches its migrations
✓ The migrations match reylo/schema.sql
✓ Tested 1 pending migration:
    · 20261104140347_add_bio.sql
```

A dry run verifies schema drift against the replayed history and checks `reylo/schema.sql` and `reylo.lock`. It also counts live rows in any table or column a pending migration drops.

Pass a build or type-check command after `--` to check code against the post-migration schema:

```sh
reylo migrate deploy --dry-run -- next build
```

Reylo copies the post-migration in-memory shadow to a temporary file for your command, then removes it.

### Rollback-safe deploys

If a database already ran newer migrations than your current build's lockfile, `deploy` warns and runs nothing:

```terminal
$ reylo migrate deploy
! This database ran a migration these files don't have (20261201110000_add_bio.sql), so nothing will run
```

This lets older application releases start during a rollback without failing startup. A split history or an edited migration is still refused.

### SQLite configuration

Use [`migrate.schema`](https://reylo.dev/docs/configuration#migrateschema) in `.reylo.yaml` to read your SQLite schema from a command instead of `reylo/schema.sql`:

`.reylo.yaml`:

```yaml
migrate:
  schema: $(cat schema/tables.sql schema/views.sql)
```

Use [`migrate.exclude`](https://reylo.dev/docs/configuration#migrateexclude) to omit unmanaged tables or views from every comparison and wipe:

`.reylo.yaml`:

```yaml
migrate:
  exclude:
    tables: [sync_state, cache_*]
```

Only `tables` is valid under `migrate.exclude` on SQLite. It matches tables, views, and virtual shadow tables. Listing `triggers` is refused because table rebuilds drop and recreate triggers, so Reylo must track every trigger.

## Programmatic API (preview)

Run locked migrations straight from your TypeScript code at app startup.

### In-process WebAssembly deploys

Pass your app's SQLite connection to `migrate(db)` to run `reylo migrate deploy` in-process via WebAssembly:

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

It runs on Node, Bun, and Deno without the `reylo` CLI binary. It also supports `@tursodatabase/database/compat` and resolves to the applied migration names.

### Bundler integration

Reylo's bundler plugins embed your locked migrations directly into your app bundle when you call `migrate(db)` or `migrate(ctx.storage)`:

`vite.config.ts`:

```ts
import { defineConfig } from "vite";
import reylo from "reylo/vite";

export default defineConfig({
  plugins: [reylo()],
});
```

Every supported bundler embeds migrations through its Reylo plugin:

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

Call `migrate()` or `migrate({ url })` to run the `reylo` CLI binary directly:

`deploy.ts`:

```ts
import { migrate } from "reylo";

// runs reylo migrate deploy against direct_url
await migrate();

// or target another SQLite file or Turso Cloud libsql:// URL
await migrate({ url: process.env.TURSO_DATABASE_URL });
```

CLI-backed calls read `reylo/` from disk and require `reylo` and its platform binary package beside your app.

## Turso, D1, and Durable Objects

Reylo Migrate works across Cloudflare Durable Objects, Cloudflare D1, and Turso.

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

The [Durable Objects](https://reylo.dev/docs/durable-objects#migrations) overload runs synchronously and returns the applied migration names. Reylo's Vite and esbuild plugins bundle your locked migrations automatically. Generated rebuilds rebuild referencing tables together. In Reylo 0.13 and earlier, a migration that removes a table [can still delete rows](https://reylo.dev/docs/durable-objects#migrations).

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

Reylo ignores `d1_migrations` and `_cf_*` tables when comparing schemas. Existing D1 databases need `init.sql` recorded in `d1_migrations` before the first [Wrangler deploy](https://reylo.dev/docs/d1#migrations).

### Turso Cloud and Turso's engine

Deploy directly to Turso Cloud over its `libsql://` URL:

```sh
npx reylo migrate deploy --url "libsql://app-acme.turso.io?authToken=$TURSO_AUTH_TOKEN"
```

Turso Cloud and projects using libSQL-only SQL run in-memory shadows on libSQL's own engine. That includes vector indexes and `alter table … alter column`.

Projects using `@tursodatabase/database` and `using fts` indexes run shadows through your installed [Turso engine](https://reylo.dev/docs/turso#migrations). Deploy them at startup with `await migrate(db)`.
