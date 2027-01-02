# Usage

> Workflows for developing locally, making schema changes, deploying, and configuring your schema and lockfile with Reylo Migrate.

Each workflow below runs through the [CLI](https://reylo.dev/docs/migrate/cli) or the [programmatic API](https://reylo.dev/docs/migrate/usage#api).

## Workflows

From everyday development to production deploys and hotfixes.

### Developing locally

Push edits to your development database as you work. Then write the migration and lock it:

```terminal
# sync your database with schema.sql (dev only, possibly destructive)
# use --watch to push on every save
$ reylo db push

# write the migration; dev records it without running it again
$ reylo migrate new add_bio
$ reylo migrate dev
```

A destructive or ambiguous push is refused until you confirm it. To accept everything at once, pass `--force`:

```terminal
$ reylo db push
✗ This push drops the column users.nick and its data
  To drop it:
    reylo db push --drop users.nick
  Accept all destructive changes:
    reylo db push --force

Nothing was changed.
```

With `--force`, an ambiguous column change becomes a rename if both types are the same kind, such as two numbers. Otherwise the old column is dropped. A push never asks for `--blocking`.

### Deploying

Try the deploy, run it, then confirm it:

```terminal
# in CI, before you deploy: on shadow databases, running nothing
$ reylo migrate deploy --dry-run

# when you deploy
$ reylo migrate deploy

# after: exits 1 unless the database has run every migration, or 2 if it can't be reached
$ reylo migrate status
```

Run the deploy before your new code goes live. When two deploys run at once:

- **On Postgres, MySQL, and SQL Server,** they take turns. So each instance of your app can run [`migrate()`](https://reylo.dev/docs/migrate/usage#api) as it starts instead. Your app's database user then needs permission to alter the schema. A separate deploy step avoids that.
- **On [Aurora DSQL](https://reylo.dev/docs/aurora-dsql#migrations),** the second is refused.
- **On [Turso Cloud](https://reylo.dev/docs/turso#migrations),** the second waits if it's on the same machine. From another machine, it's refused.

To keep development commands off production, [protect it](https://reylo.dev/docs/migrate/cli#protect) once with `reylo db protect`.

On a rollback, an older release warns, runs nothing, and still starts. Queries that read what newer migrations changed fail when they run.

Your old code keeps serving while the deploy runs. Drop a column only once no running code reads it. To check, lint a checkout of the deployed release (such as `git worktree add live <tag>`) against the migrated schema:

```terminal
$ reylo migrate deploy --dry-run -- reylo lint live/queries
✓ This database matches its migrations
✓ The migrations match reylo/schema.sql
✓ Tested 1 pending migration:
    · 20261218191734_rename.sql
✓ Running on a temporary database with the schema this deploy leaves:
  reylo lint live/queries
live/queries/add_user.sql:1:27 - error: column "name" of relation "users" does not exist (42703)

1 insert into users (email, name) values (:email, :name);
                            ~~~~

✓ live/queries/all.sql

live/queries/get_user.sql:1:12 - error: column "name" does not exist (42703)

1 select id, name from users where id = :id;
             ~~~~

Found 2 errors in 2 files.

Errors  Files
     1  live/queries/add_user.sql:1
     1  live/queries/get_user.sql:1
```

It exits 1 on a broken query, including an insert that misses a newly required column. It reads the temporary database, whatever URL the checkout's `.reylo.yaml` has. To undo a deployed migration, revert `reylo/schema.sql` and write a new migration. Don't edit deployed files.

### Switching branches

After a switch, a pull, or a merge, run `reylo migrate dev`:

```terminal
# rewind what feature-a ran, and run what's new on feature-b
$ git switch feature-b
$ reylo migrate dev
Applying to postgres://localhost:5432/app
  ↺ 20261104120000_add_tags.sql   rewound: it isn't in the migrations
    ! Dropped tags
  ✓ 20261104130000_add_posts.sql  applied · 3 ms
✓ Wrote reylo/reylo.lock

# after a conflict on reylo/reylo.lock, keep main's lines, then add yours back after them
$ reylo migrate dev
```

### Resetting the database

Rebuild your development database from your migrations, or empty it:

```terminal
# drop everything and run every migration
$ reylo db reset

# keep the schema, delete every row, and load your seed
$ reylo db wipe && reylo run --file seed.sql
```

### Running migrations from code

Run your migrations from code:

**TypeScript**, `server.ts`:

```ts
import { migrate } from "reylo";

// reylo migrate deploy, in this directory, on direct_url's database
const ran = await migrate();
```

**Rust**, `src/main.rs`:

```rust
let pool = sqlx::PgPool::connect(&std::env::var("DATABASE_URL")?).await?;

// reylo migrate deploy, on the pool's database
let ran = reylo::migrate!().run(&pool).await?;
```

**Rust (tokio-postgres)**, `src/main.rs`:

```rust
let (mut client, connection) = tokio_postgres::connect(&url, NoTls).await?;
tokio::spawn(connection);

// reylo migrate deploy, on the client's database
let ran = reylo::tokio_postgres::migrate!().run(&mut client).await?;
```

It resolves to the names of the migrations it ran, and rejects with the deploy's problems. Pass `url` for another database:

```ts
await migrate({ url: process.env.PRODUCTION_URL });
```

Or pass your app's own client. The migrations run on it, and your install doesn't need the command line:

`postgres.js`:

```ts
// postgres.js 4 or later
const sql = postgres(process.env.DATABASE_URL!);
await migrate(sql);
```

**pg**:

```ts
const pool = new pg.Pool({ connectionString: process.env.DATABASE_URL! });
await migrate(pool);
```

**mysql2**:

```ts
const pool = mysql.createPool(process.env.DATABASE_URL!);
await migrate(pool);
```

**SQLite**:

```ts
// Turso's own engine, better-sqlite3, node:sqlite or bun:sqlite
const db = await connect("app.db");
await migrate(db);
```

To deploy into a database shared with another app, pass `driftCheck: false`, with a client or with `url`:

```ts
await migrate(pool, { driftCheck: false });
```

How `migrate()` runs:

- **With a client:** Runs the same deploy as the CLI, in WebAssembly on Node, Bun, and Deno ([Postgres](https://reylo.dev/docs/migrate/postgres#programmatic-api), [MySQL](https://reylo.dev/docs/migrate/mysql#programmatic-api), and [SQLite](https://reylo.dev/docs/migrate/sqlite#programmatic-api)).
- **Direct connections:** On Postgres and MySQL, connect directly, never through a transaction pooler. On Postgres, Neon `-pooler`, Supabase port 6543, Prisma Postgres `pooled.db.prisma.io`, PlanetScale port 6432, and Xata `-pooler` are refused before connecting. If any other transaction pooler on Postgres keeps the run's database lock, the run fails at the end, and names the `pg_terminate_backend` query that clears it.
- **Bundled migrations:** When you pass a client, Reylo's plugins for Vite, Rollup, Rolldown, esbuild, Bun, Next.js (`withReylo`), webpack, and Rspack bundle your migrations.
- **Migrations on disk:** Without a bundler, with `reylo` left external, or without a client, `migrate()` reads `reylo/` or your [`dir`](https://reylo.dev/docs/configuration#dir) at run time. SQL Server (preview) works only without a client. A Durable Object always needs the bundler plugin.

A bundle embeds migrations from the project it's built in. To bundle another package's migrations in a monorepo, pass `project` to the plugin:

`apps/migrator/tsdown.config.ts`:

```ts
import reylo from "reylo/rolldown";
import { defineConfig } from "tsdown";

export default defineConfig({
  entry: ["src/index.ts"],
  deps: { alwaysBundle: ["reylo", "@acme/db"] }, // tsdown leaves dependencies out by default
  plugins: [reylo({ project: "../../packages/db" })], // relative to the build's root
});
```

The build fails if that directory is missing or has no migrations directory. Every plugin takes `project`. For webpack and Rspack, write `rule({ project })`. For Next.js, write `withReylo(config, { project })`, with an absolute path. In Vitest, those migrations run in tests and global setup.

Without a client, `migrate()` runs the `reylo` CLI. Keep `reylo` and its `@reylosql/engine-<platform>` package installed beside your bundle. To point elsewhere, set `REYLO_CONFIG` or `REYLO_ENGINE_PATH`:

```sh
REYLO_CONFIG=/srv/app/.reylo.yaml       # the project file; dir is relative to it
REYLO_ENGINE_PATH=/opt/reylo/bin/reylo  # the reylo executable, instead of the platform package
```

In Rust, `.run()` returns the same names, or an error with the deploy's problems. The error's `.applied()` lists the migrations that ran before one failed. The macro compiles your migrations into the crate, so the app runs the ones it was built with. To check the database without changing it, call `.status()`:

```rust
let status = reylo::migrate!().status(&pool).await?;
if !status.is_current() {
    eprintln!("{status}");
}
```

A run holds a session, so connect directly, never through a transaction pooler. On sqlx, Neon `-pooler`, Supabase port 6543, Prisma Postgres `pooled.db.prisma.io`, PlanetScale port 6432, and Xata `-pooler` are refused before connecting. If any other transaction pooler keeps the run's database lock, the run fails at the end, and names the `pg_terminate_backend` query that clears it.

The crate compiles again when a migration, the lock, `reylo/schema.sql`, or `.reylo.yaml` changes. Running `reylo migrate dev` adds each new migration to the lock. If you have no lock, have a build script watch the directory:

`build.rs`:

```rust
fn main() {
    println!("cargo:rerun-if-changed=reylo/migrations");
}
```

Switching `REYLO_CONFIG`, or changing an environment or `.env` variable that `.reylo.yaml` reads, doesn't recompile `reylo::migrate!()`. Neither does editing a `.reylo.yaml` with a database URL written in it. After one of these changes `dir` or `migrate.exclude`, clean the package with the same profile and target. Match any custom build or target directory, including `build.build-dir` or `CARGO_BUILD_BUILD_DIR`:

```sh
cargo clean -p my-app --release && cargo build -p my-app --release
```

A [Cloudflare Durable Object](https://reylo.dev/docs/durable-objects#migrations) runs its migrations on itself, from its constructor.

### Moving from another tool

Start from a database your old tool migrated, then record the baseline on every other database:

```terminal
# write schema.sql and init.sql from your development database
$ reylo migrate init

# record init.sql as run on production, running nothing
$ reylo migrate history push --url $PROD_URL
```

Reylo leaves the old tool's history table out of both files and every comparison. Drop it once nothing reads it:

**Prisma 8**:

```sql
drop table if exists prisma.config, prisma.contract, prisma.ledger, prisma.signatures;

-- where nothing else is in the prisma schema
drop schema if exists prisma;
```

**Prisma 7**:

```sql
drop table if exists _prisma_migrations;
```

**Drizzle Kit**:

```sql
drop table if exists drizzle.__drizzle_migrations;

-- where nothing else is in the drizzle schema
drop schema if exists drizzle;
```

### Adopting a hotfix

To keep a change you made on production by hand:

```terminal
# print what the database has, and copy the change into reylo/schema.sql
$ reylo db introspect --url $PROD_URL

# write its migration, run it in development, and record it on production
$ reylo migrate new users_email
$ reylo migrate dev
$ reylo migrate history push --url $PROD_URL
```

If production hasn't run every migration ahead of yours, `reylo migrate history push` moves yours ahead of them in the lock. Record the new order in development too, then deploy the rest:

```terminal
# record the lock's new order on your development database, running nothing
$ reylo migrate history push

# run the migrations production hasn't run
$ reylo migrate deploy --url $PROD_URL
```

It won't move yours past a migration that changes data. It refuses, and says to undo your change on production, then deploy. It prints the undo if it can run it safely. A server that ran them before yours, such as staging, takes your change too. Its deploy refusal gives the commands.

## Schema changes

How Reylo Migrate handles drops, renames, blocking changes, and table rebuilds.

### Dropping a column or table

Dropping a table or column is refused until you name it:

`schema.sql`:

```sql
create table users (
  id integer primary key,
  email text not null, -- [!code --]
  email text not null -- [!code ++]
  bio text -- [!code --]
);
```

Name it with `--drop`:

```terminal
$ reylo migrate new drop_bio
✗ This migration drops the column users.bio and its data
  To drop it:
    reylo migrate new drop_bio --drop users.bio

Nothing was changed.

$ reylo migrate new drop_bio --drop users.bio
✓ Wrote reylo/migrations/20261104150000_drop_bio.sql
  - dropped column users.bio

  ! drops column users.bio and its data
```

A table is named alone:

```terminal
$ reylo migrate new drop_tags --drop tags
✓ Wrote reylo/migrations/20261104150000_drop_tags.sql
  - dropped table tags

  ! drops table tags and its rows
```

### Renaming a column

A column replaced by one just like it is a rename, which keeps its rows:

`schema.sql`:

```sql
create table users (
  id integer primary key,
  email text not null,
  bio text -- [!code --]
  about text -- [!code ++]
);
```

It's written as a rename, and says so:

```terminal
$ reylo migrate new rename_bio
✓ Wrote reylo/migrations/20261104150000_rename_bio.sql
  ~ renamed column users.bio → about

  ! assumes column users.bio was renamed about, keeping its rows
    If they're different columns, delete the file and run:
      reylo migrate new rename_bio --drop users.bio
```

The migration says what to write if they're two columns:

`20261104150000_rename_bio.sql`:

```sql
-- users.bio is renamed about, keeping its rows. If they are two columns, write instead:
--   alter table users drop column bio;
--   alter table users add column about text;
alter table users rename column bio to about;
```

"Just like it" means the same type, nullability, default, and collation. A column that differs in any of them could be either, so you say which:

`schema.sql`:

```sql
create table posts (
  id integer primary key,
  title varchar(100) -- [!code --]
  heading varchar(200) -- [!code ++]
);
```

Rename it with `--rename`, or drop it with `--drop`:

```terminal
$ reylo migrate new rename_title
✗ This migration can't tell a rename from a new column
    - column posts.title character varying(100)
    + column posts.heading character varying(200)
  To rename the column, keeping its rows:
    reylo migrate new rename_title --rename posts.title=heading
  To drop the column and its data, and add a new one:
    reylo migrate new rename_title --drop posts.title

Nothing was changed.

$ reylo migrate new rename_title --rename posts.title=heading
✓ Wrote reylo/migrations/20261104150000_rename_title.sql
  ~ renamed column posts.title → heading
```

Several at once are asked together:

`schema.sql`:

```sql
create table posts (
  id integer primary key,
  title varchar(100) -- [!code --]
  heading varchar(200) -- [!code ++]
);

create table users (
  id integer primary key,
  bio varchar(200) -- [!code --]
  about text -- [!code ++]
);
```

Pick a flag for each:

```terminal
$ reylo migrate new tidy_columns
✗ This migration can't tell renames from new columns
    - column posts.title character varying(100)
    + column posts.heading character varying(200)
    - column users.bio character varying(200)
    + column users.about text
  For each, rename it to keep its rows, or drop it and add the new one:
    --rename posts.title=heading   or   --drop posts.title
    --rename users.bio=about       or   --drop users.bio
  Add the flags you picked to:
    reylo migrate new tidy_columns

Nothing was changed.

$ reylo migrate new tidy_columns --rename posts.title=heading --drop users.bio
✓ Wrote reylo/migrations/20261104150000_tidy_columns.sql
  ~ renamed column posts.title → heading
  + added column users.about
  - dropped column users.bio

  ! drops column users.bio and its data
```

### Adding indexes and constraints

How Reylo Migrate handles new indexes and constraints depends on the database:

**Postgres**

New and changed indexes build with [`concurrently`](https://reylo.dev/docs/migrate/postgres#concurrent-indexes). New `CHECK`, `FOREIGN KEY`, and `SET NOT NULL` constraints split across two files. For `CHECK` and `SET NOT NULL`, the first file starts with a [strict row pre-check](https://reylo.dev/docs/migrate/postgres#strict-checks). An exclusion constraint needs `--blocking`. So does a unique index or key that must be dropped before it's rebuilt.

**MySQL**

Adding a foreign key to an existing table blocks writes while MySQL scans its rows. So `reylo migrate new` requires [`--blocking`](https://reylo.dev/docs/migrate/mysql#locks-table-copies-and-ddl-commits).

**SQLite**

Constraint and schema edits write [table rebuilds](https://reylo.dev/docs/migrate/sqlite#table-rebuilds) that are safe with foreign keys on. Rows, `rowid`, and dependent objects stay intact.

### Changing a column's type

A type change that loses values is refused until you name the column with `--drop`:

`schema.sql`:

```sql
create table events (
  id integer primary key,
  starts_at timestamptz not null, -- [!code --]
  price numeric(10, 2) -- [!code --]
  starts_at date not null, -- [!code ++]
  price numeric(10, 0) -- [!code ++]
);
```

Each loss names its flag, and the last gives one command for all of them:

```terminal
$ reylo migrate new dates_only
✗ Column events.price changes from numeric(10,2) to numeric(10,0), which rounds to whole numbers
  Accept this change:
    --drop events.price

✗ Column events.starts_at changes from timestamp with time zone to date, which keeps only the date
  Accept this change:
    --drop events.starts_at
  It also rewrites events, copying every row while it blocks reads and writes to it.
  Accept all changes:
    reylo migrate new dates_only \
      --drop events.price,events.starts_at \
      --blocking

Nothing was changed.
```

Run it:

```terminal
$ reylo migrate new dates_only --drop events.price,events.starts_at --blocking
✓ Wrote reylo/migrations/20261104150000_dates_only.sql
  ~ changed column events.price
  ~ changed column events.starts_at

  ! rewrites events, copying every row while it blocks reads and writes to it
  ! changes column events.price from numeric(10,2) to numeric(10,0), which rounds to whole numbers
  ! changes column events.starts_at from timestamp with time zone to date, which keeps only the date
```

A change that fails on an existing value, such as a shorter `varchar`, isn't asked about. The migration fails on that row instead. On SQLite, only a change from text to a number loses values.

On Postgres, changing between types with no cast, like `integer` to `interval`, is refused too, because the values would convert through text. One enum to another still converts by label.

### Renaming a table

A table replaced by one with the same columns is a rename:

`schema.sql`:

```sql
create table users ( -- [!code --]
create table accounts ( -- [!code ++]
  id integer primary key,
  email text not null
);

create table posts (
  id integer primary key,
  user_id integer references users (id) -- [!code --]
  user_id integer references accounts (id) -- [!code ++]
);
```

It's written as a rename, including objects named after the table:

```terminal
$ reylo migrate new rename_users
✓ Wrote reylo/migrations/20261104150000_rename_users.sql
  ~ renamed table users → accounts

  ! assumes table users was renamed accounts, keeping its rows
    If they're different tables, delete the file and run:
      reylo migrate new rename_users --drop users
```

A table that shares most of its columns could be either:

`schema.sql`:

```sql
create table orders ( -- [!code --]
create table invoices ( -- [!code ++]
  id integer primary key,
  customer text not null,
  total numeric(10, 2) not null,
  note text -- [!code --]
  paid_at timestamptz -- [!code ++]
);
```

Each answer is a command:

```terminal
$ reylo migrate new invoices
✗ This migration can't tell a rename from a new table
    - table orders
    + table invoices
    - column orders.note text
    + column invoices.paid_at timestamp with time zone
  To rename the table, keeping its rows:
    reylo migrate new invoices \
      --drop invoices.note \
      --rename orders=invoices
  To drop the table and its data, and create a new one:
    reylo migrate new invoices --drop orders

Nothing was changed.

$ reylo migrate new invoices --drop invoices.note --rename orders=invoices
✓ Wrote reylo/migrations/20261104150000_invoices.sql
  ~ renamed table orders → invoices
  + added column invoices.paid_at
  - dropped column invoices.note

  ! drops column invoices.note and its data
```

### Rewriting a large table

On Postgres and MySQL, any change that copies a table while blocking writes requires `--blocking`:

`schema.sql`:

```sql
create table payments (
  id integer primary key,
  amount integer not null -- [!code --]
  amount bigint not null -- [!code ++]
);
```

Accept it where the table is small:

```terminal
$ reylo migrate new widen_amount
✗ This migration rewrites payments, copying every row while it blocks reads and writes to it
  On a large table, writes wait until it finishes.
  To avoid copying the table, add a new column, fill it in batches, then swap the two, each in its own migration.
  Allow blocking writes if the table is small:
    reylo migrate new widen_amount --blocking

Nothing was changed.

$ reylo migrate new widen_amount --blocking
✓ Wrote reylo/migrations/20261104150000_widen_amount.sql
  ~ changed column payments.amount

  ! rewrites payments, copying every row while it blocks reads and writes to it
```

Passing `--blocking` writes a `-- blocks writes:` line at the top of the file:

`20261104150000_widen_amount.sql`:

```sql
-- blocks writes: payments
alter table payments alter column amount type bigint;
```

Without that line, `reylo migrate deploy --dry-run` exits 1 on Postgres and MySQL when a migration blocks writes while reading every row. How the line works:

- **What needs one.** On a small table, add one comment for each table that's blocked. These can block: table copies, plain indexes, checks or foreign keys without `not valid`, `alter domain`, and locks inside `do` blocks and functions. Name both tables of a foreign key. Name a partitioned table, not its partitions.
- **Backfills.** Put a backfill in its own migration. In a file that already locked the table, such as with `alter table`, a full-table `update`, `insert … select`, or `create table … as` holds that lock while it runs.
- **Names.** A table name can be schema-qualified or bare, quoted or unquoted, in any `--` comment.
- **What never needs one.** A lock Reylo isn't sure of, or a table an earlier pending migration creates. But if a new table takes an existing table's name, blocking it still fails.
- **Deploys.** A real deploy checks this [only on MySQL](https://reylo.dev/docs/migrate/mysql#locks-table-copies-and-ddl-commits). Adding a comment doesn't change the checksum in `reylo.lock`.
- **Reylo's own lines.** Keep the `-- blocks writes:` lines Reylo writes, even when one database's dry run doesn't report that table. Another database's partitions may still need them.

On a large table, writes wait for as long as the copy takes. To avoid copying the table, add a new column and backfill it in batches. Swap the two in a later migration.

### Partitioning a table

Postgres can't partition a table in place:

`schema.sql`:

```sql
create table users (id integer primary key, name text); -- [!code --]
create table users (id integer primary key, name text) partition by hash (id); -- [!code ++]
create table users_p0 partition of users for values with (modulus 2, remainder 0); -- [!code ++]
create table users_p1 partition of users for values with (modulus 2, remainder 1); -- [!code ++]
```

So the migration creates it again, and is refused:

```terminal
$ reylo migrate new partition_users
✗ Postgres can't make users a partitioned table in place
  A table is partitioned only when it's created, so this migration drops users and its rows to create it again.
  To keep the rows, add this SQL to the generated migration:
    -- at the top
    -- blocks writes: users
    lock table users in exclusive mode;
    create table users_rows as select * from users;
    -- right after it creates users and its partitions
    insert into users (id, name) select id, name from users_rows;
    drop table users_rows;
  To write it, dropping the rows:
    reylo migrate new partition_users --drop users

Nothing was changed.
```

Write it with `--drop users`, and add those lines:

`20261104150000_partition_users.sql`:

```sql
-- blocks writes: users -- [!code ++]
lock table users in exclusive mode; -- [!code ++]
create table users_rows as select * from users; -- [!code ++]
-- loses data: users
drop table users;
create table users (
  id integer not null,
  name text,
  constraint users_pkey primary key (id)
) partition by hash (id);
create table users_p0 partition of users for values with (modulus 2, remainder 0);
create table users_p1 partition of users for values with (modulus 2, remainder 1);
insert into users (id, name) select id, name from users_rows; -- [!code ++]
drop table users_rows; -- [!code ++]
```

The same goes for a partitioned table made plain, and a changed partition key.

## Schema and lockfile

Where Reylo Migrate reads your schema, how it orders migrations, and how to work without `schema.sql` or `reylo.lock`.

### Declaring your schema

Declare your schema in `reylo/schema.sql`, using every feature your database supports:

| Database | Tracked objects |
| --- | --- |
| [Postgres](https://reylo.dev/docs/migrate/postgres#schema-schemasql) | Tables, constraints, exclusion constraints, partial and expression indexes, generated and identity columns, views, materialized views, triggers, event triggers, routines, enums, domains, composite and range types, partitions, RLS policies, grants, comments, extensions, and publications |
| [MySQL](https://reylo.dev/docs/migrate/mysql#schema-schemasql) | Tables, `CHECK` constraints, table options, generated columns, indexes, views, triggers, functions, procedures, events, `ENUM` and `SET`, partitions, grants, and comments |
| [SQLite](https://reylo.dev/docs/migrate/sqlite#schema-schemasql) | Tables, `STRICT` and `WITHOUT ROWID` options, constraints, generated columns, partial and expression indexes, views, triggers, and virtual tables |

Edit any of these in `schema.sql`:

`schema.sql`:

```sql
create policy docs_read on docs for select to reader using (owner_name = current_user); -- [!code --]
create policy docs_read on docs for select to reader, writer using (owner_name = current_user or body is null); -- [!code ++]
```

Reylo writes the migration:

`20261106120000_writers_read.sql`:

```sql
drop policy docs_read on docs;
create policy docs_read on docs for select to reader, writer using (owner_name = current_user or body is null);
```

Roles and server accounts belong to the server, so create them outside `schema.sql`.

### Ordering with a lockfile

The lockfile `reylo/reylo.lock` lists your migrations in order, each with a checksum chained to the one before. A migration it doesn't list yet is a draft, free to edit:

`reylo.lock`:

```yaml
version: 1
schema: c7bf681b
migrations:
  - name: 20261104120000_users.sql
    checksum: c86e9de4
  - name: 20261104140347_add_bio.sql
    checksum: 78ad08c0
```

Two branches that each add a migration conflict on the lock in git. Keep main's lines, then run `reylo migrate dev` to add yours after them.

### Using a generated schema (preview)

To read your schema from a command instead of `reylo/schema.sql`, set [`migrate.schema`](https://reylo.dev/docs/configuration#migrateschema) in `.reylo.yaml`:

`.reylo.yaml`:

```yaml
migrate:
  schema: $(npx drizzle-kit export)
```

Combine hand-written SQL with generated files:

`.reylo.yaml`:

```yaml
migrate:
  # a hand-written file plus one a generator writes
  schema: $(cat reylo/schema.sql reylo/melange.generated.sql)
```

The output is your whole schema, so anything missing from it is planned as a drop. Reylo reads it in memory and writes no file. It refuses a `reylo/schema.sql` that the command doesn't read. The lock holds a checksum of the output, as it does for `schema.sql`. Running `reylo migrate deploy` never runs the command, but `deploy --dry-run` does.

### Working without a schema file

Delete `schema.sql`, and your migrations are your schema.

Write migrations by hand, or change your development database and let `reylo migrate new` write the migration:

```terminal
$ reylo run 'alter table users add column bio text'
✓ alter table users add column bio text

$ reylo migrate new add_bio
✓ Wrote reylo/migrations/20261104140347_add_bio.sql
  + added column users.bio

$ reylo migrate dev
Applying to postgres://localhost:5432/app
  + 20261104140347_add_bio.sql  recorded: already in place
✓ Wrote reylo/reylo.lock
```

What changes:

- Checks against `schema.sql` are skipped.
- Your development database stands in for `schema.sql`, so `reylo migrate new` refuses until it has run every migration.
- There's nothing to push, so `reylo db push` refuses.

You lose the one file that shows your whole schema.

### Working without a lockfile

Delete `reylo.lock`, and your migrations run in name order.

Status says so:

```terminal
$ reylo migrate status
Migrations on postgres://localhost:5432/app
  ✓ init.sql                 applied 2026-11-04 12:00 UTC
  ✓ 20261105090000_tags.sql  applied 2026-11-05 09:00 UTC
✓ Unchanged since its last migration
» With no lock, migrations run in filename order
  To write one:
    reylo migrate lock
» With no lock, a dry run checks reylo/schema.sql against the migrations
  To check it:
    reylo migrate deploy --dry-run
```

Without a lock, a merged migration can sort before one a database already ran. Then `reylo migrate dev` and `reylo migrate deploy` replay both orders on a shadow database, and refuse the migration if they end differently:

```terminal
$ reylo migrate deploy
✗ Migration 20261105080000_no_nick.sql comes before 20261105090000_nick.sql, which this database already ran
  A fresh database, which runs them in name order, ends with a different schema:
    --- this database
    +++ a fresh database
    + column users.nick text
  Give it a later name, so that every database runs it after 20261105090000_nick.sql:
    mv reylo/migrations/20261105080000_no_nick.sql reylo/migrations/20261105090001_no_nick.sql

Nothing was changed.
```

You give up:

- **The same data everywhere.** No check can show that data written in two orders matches.
- **Checksums.** A migration edited before any database ran it goes unseen.

Only a missing lock turns this on. If `reylo.lock` is there but can't be read, every command refuses it.

To turn the lock back on, run `reylo migrate lock`.
