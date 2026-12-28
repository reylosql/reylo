# Postgres

> SQL-first Postgres migrations with concurrent indexes, strict checks, RLS policies, triggers, views, partitions, and shadow-DB dry runs.

[Reylo Migrate](https://reylo.dev/docs/migrate) is a standalone CLI. It diffs your Postgres `schema.sql` into plain SQL migrations, with no Node or TypeScript:

What it does on Postgres (see the [tool comparison](https://reylo.dev/docs/migrate/compare)):

- **Concurrent indexes and non-blocking constraints.** Builds indexes with `CREATE INDEX CONCURRENTLY`. Adds a `CHECK` or foreign key as `NOT VALID` in one file, and validates it in the next. A deploy waits 500 ms for a lock, then retries.
- **Strict checks and live-row dry runs.** Finds rows that break a new `CHECK` or `NOT NULL` before the DDL runs, without blocking writes. Dry runs check live rows too, and print a `SELECT` that lists the bad ones.
- **RLS, triggers, and views.** Diffs RLS policies, triggers, views, materialized views, functions, partitions, enums, domains, exclusion constraints, and extensions.
- **Explicit drops, renames, and drift checks.** Refuses a drop or a lossy cast until you name it with `--drop` or `--rename`. Catches schema drift before a deploy.

Supported setups:

| | |
| --- | --- |
| Install | Standalone native binary (Homebrew, curl, PowerShell, Scoop, or npm) |
| Postgres versions | 14 to 19 |
| Connection | Direct Postgres URL in `DATABASE_URL` or [`direct_url`](https://reylo.dev/docs/configuration#direct_url), never a transaction pooler |
| Shadow databases | `CREATE DATABASE` on your server (cached up to 32), or [`shadow_url`](https://reylo.dev/docs/configuration#shadow_url) |
| Hosted platforms | [Supabase](https://reylo.dev/docs/supabase), [Neon](https://reylo.dev/docs/neon), [Prisma Postgres](https://reylo.dev/docs/prisma-postgres), [Aurora DSQL](https://reylo.dev/docs/aurora-dsql), Azure, and Timescale Cloud |
| Programmatic API | Optional. Call `migrate(client)` to run inside your JS/TS app through WebAssembly (`pg` or postgres.js 4+), or `migrate()` to run the CLI |
| Query typing | Optional TypeScript type inference for `.sql` queries ([Postgres queries](https://reylo.dev/docs/postgres)) |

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

Point `DATABASE_URL` at your development database, then start your migrations from it:

```terminal
$ export DATABASE_URL=postgres://localhost:5432/app
$ reylo migrate init
✓ Initialized reylo/ from postgres://localhost:5432/app
  reylo/
  ├── schema.sql          this database's schema
  ├── migrations/
  │   └── init.sql        same schema, recorded as run here
  └── reylo.lock          the order the migrations run in
```

To read only some schemas, pass `--schema`. Commit the `reylo/` directory to version control. To move it, set [`dir`](https://reylo.dev/docs/configuration#dir).

Edit `reylo/schema.sql`:

`reylo/schema.sql`:

```sql
create table users (
  id integer primary key,
  email text not null -- [!code --]
  email text not null, -- [!code ++]
  bio text -- [!code ++]
);
```

Generate the next migration:

```terminal
$ reylo migrate new add_bio
✓ Wrote reylo/migrations/20261104140347_add_bio.sql
  + column users.bio
```

The generated migration is plain SQL. Edit it if you need a backfill:

`reylo/migrations/20261104140347_add_bio.sql`:

```sql
alter table users add column bio text;
```

Apply pending migrations to your development database and update `reylo.lock`:

```terminal
$ reylo migrate dev
Applying to postgres://localhost:5432/app
  ✓ 20261104140347_add_bio.sql  applied · 4 ms
✓ Wrote reylo/reylo.lock
```

Commit the migration with `reylo.lock`, then deploy to production ([workflows](https://reylo.dev/docs/migrate/usage), [CLI reference](https://reylo.dev/docs/migrate/cli)):

```terminal
$ reylo migrate deploy
Applying to postgres://db.example.com/app
  ✓ 20261104140347_add_bio.sql  applied · 12 ms
✓ Applied 1 migration
```

## Non-blocking migrations (preview)

Reylo Migrate writes migrations that avoid long locks on live tables.

### Concurrent indexes

A new index on an existing table builds with `concurrently`, without blocking writes:

`reylo/schema.sql`:

```sql
create table orders (
  id bigint generated always as identity primary key,
  email text not null,
  total numeric(10, 2) not null
);

create index orders_email on orders (email); -- [!code ++]
```

Generate the migration:

```terminal
$ reylo migrate new index_order_email
✓ Wrote reylo/migrations/20261201003835_index_order_email.sql
  + index orders_email on orders
```

Reylo writes the concurrent build into its own migration file:

`reylo/migrations/20261201003835_index_order_email.sql`:

```sql
create index concurrently orders_email on orders (email);
```

When you change an index, a primary key, or a unique constraint, Reylo builds the replacement beside the old one. Once it's ready, Reylo swaps it in and drops the old one. Some changes must drop the old index first, such as a partial index over a column whose type changes. Then:

- **A unique index**, a primary key, or a unique constraint is rebuilt in the same transaction, along with any index built between the drop and the rebuild. These builds block writes, so they need `--blocking`.
- **Any other index** is rebuilt with `concurrently` in the next file.

If a deploy is killed during a concurrent build or drop, Postgres keeps running it in the background:

- **Still running:** The next `reylo migrate deploy` waits for it, records the migration, and continues. If your role's `lock_timeout` or `statement_timeout` ends the wait, the error names the process. A `--dry-run` reports the index and the process, with a `pg_cancel_backend()` query to stop it.
- **Finished:** The next deploy records the migration without running it again, and continues.
- **Failed or cancelled:** An unfinished build leaves the index invalid. The next deploy drops it and builds it again. An unfinished drop is finished and recorded.

### Strict checks and split constraints

A plain `alter table` that adds a `CHECK` constraint scans every row under `ACCESS EXCLUSIVE`, which blocks reads and writes. Adding it `not valid` skips that scan. But Postgres still checks it on every later `update`, even one that touches another column:

**NOT VALID check on products (price >= 0, with row (1, 'Free sample', 0))**:

```sql
-- NOT VALID skips existing rows during ALTER TABLE
alter table products add constraint products_price_positive check (price > 0) not valid;

-- an unrelated UPDATE touching only name now fails on the old row
update products set name = 'Sample' where id = 1;
-- ERROR:  new row for relation "products" violates check constraint "products_price_positive"
-- DETAIL:  Failing row contains (1, Sample, 0).

-- VALIDATE fails too, leaving the unvalidated constraint live
alter table products validate constraint products_price_positive;
-- ERROR:  check constraint "products_price_positive" of relation "products" is violated by some row
```

Reylo splits `CHECK`, `FOREIGN KEY`, and `SET NOT NULL` changes across two files. When you tighten a check, file 1 drops the old one before file 2 can fail. For `CHECK` and `SET NOT NULL`, file 1 checks your rows first, without blocking writes. Tightening `price numeric not null check (price >= 0)` to `check (price > 0)` writes two migrations:

```terminal
$ reylo migrate new tighten_price
✓ Wrote reylo/migrations/20261208204530_tighten_price.sql
✓ Wrote reylo/migrations/20261208204531_tighten_price_2.sql
  ~ changed constraint products_price_check on products
```

File 1 checks existing rows before it touches the constraint, without blocking writes. File 2 validates it:

**File 1**, `20261208204530_tighten_price.sql`:

```sql
do $$
begin
  if exists (select 1 from products where not (price > 0)) then
    raise exception 'existing rows in products violate check constraint "products_price_check"'
      using errcode = 'check_violation', schema = 'public', table = 'products', constraint = 'products_price_check';
  end if;
end $$;
alter table products drop constraint products_price_check;
alter table products add constraint products_price_check check (price > 0) not valid;
```

**File 2**, `20261208204531_tighten_price_2.sql`:

```sql
alter table products validate constraint products_price_check;
```

If a row has `price = 0`, `reylo migrate deploy` fails on file 1 before altering the table. The existing check stays, and the error gives a query that lists the bad rows:

```terminal
$ reylo migrate deploy
Applying to postgres://localhost:5432/app
  ✗ 20261208204530_tighten_price.sql    failed

✗ The migration 20261208204530_tighten_price.sql failed on rows that break products_price_check
  existing rows in products violate check constraint "products_price_check"
  Nothing was recorded, so the next deploy runs it again.
  List the rows that break it:
    select * from products where not (price > 0);
  Fix them here, then deploy again:
    reylo migrate deploy
```

Running `reylo migrate deploy --dry-run` catches the same row before anything runs. It prints `✗ fails on this database: 1 row breaks products_price_check` with the same `select`.

**Why two migration files**

- **Two transactions release the exclusive lock sooner:** Each file runs in one transaction, and Postgres keeps every lock until commit. In a single file, the `ACCESS EXCLUSIVE` lock would last through the scan. In its own file, the scan runs under `SHARE UPDATE EXCLUSIVE`, which doesn't block writes. On tables of 3 million rows, a single file blocked writes for up to a second. Two files blocked them for 0 ms.
- **File 2 is still needed after the row check:** A write between the `select` and `add … not valid` can slip past the check. Until `validate constraint` finishes, Postgres marks the constraint unproven, so a later `set not null` can't skip its scan.

Strict checks also cover `SET NOT NULL`. Reylo splits it through a `not valid` check on `col is distinct from null`. If you've already checked a large table, skip the extra read with `--no-strict-checks`, or set [`migrate.strict_checks: false`](https://reylo.dev/docs/configuration#migratestrict_checks):

```terminal
$ reylo migrate new tighten_price --no-strict-checks
✓ Wrote reylo/migrations/20261208203627_tighten_price.sql
✓ Wrote reylo/migrations/20261208203628_tighten_price_2.sql
  ~ changed constraint products_price_check on products

» Backfill existing rows before add constraint … not valid. Postgres checks it on every row update, even of other columns, and keeps it if validation fails.
```

Reylo skips the pre-check on its own in three cases:

- **Same-file schema changes:** The file adds, renames, or retypes the column, or changes a function, type, or extension the check references.
- **Forced row-level security:** The table uses `FORCE ROW LEVEL SECURITY`, which could hide violating rows from the `select`.
- **Volatile or sequence calls:** The check expression calls a volatile function or a sequence function.

To change a JSON Schema or union check on live data, widen it first, and deploy readers that accept both shapes. Then switch writers, backfill old rows, and tighten the check in a later migration. An exclusion constraint blocks writes while it scans existing rows, so `new` requires `--blocking`.

### Lock timeouts and retries

Every migration that `deploy` runs in a transaction uses `set local lock_timeout = '500ms'`. If a table's lock is busy, the statement gives up quickly, so your app's queries don't queue behind it.

Reylo then rolls back, waits, and tries again, up to 10 tries in all. If every try times out, the error lists the oldest open transactions from `pg_stat_activity`. To wait longer, put your own `set local lock_timeout` in the migration.

### Enum values

Postgres can't use a new enum label in the transaction that added it. If your change adds a label and uses it, Reylo puts `alter type … add value` in its own migration first. Removing or reordering labels recreates the type and converts its columns.

### Table rewrites and lossy types

Some column changes rewrite the whole table, which blocks reads and writes until the copy is done. Reylo refuses them until you pass `--blocking`:

`reylo/schema.sql`:

```sql
create table payments (
  id integer primary key,
  amount integer not null -- [!code --]
  amount bigint not null -- [!code ++]
);
```

Running `reylo migrate new` stops and explains the rewrite:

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
  ~ column payments.amount

  ! It rewrites payments, copying every row while it blocks reads and writes to it
```

Lossy type changes, such as `numeric(10, 2)` to `numeric(10, 0)` or `timestamptz` to `date`, also require `--drop`:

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

A type change with no Postgres cast, like `integer` to `interval`, is refused, because its values would convert through text. One enum type to another still converts by label.

### Partitioned table rebuilds

Postgres can't make a partitioned table plain in place, or change its partition key. It can't partition a plain table in place either:

`reylo/schema.sql`:

```sql
create table users (id integer primary key, name text); -- [!code --]
create table users (id integer primary key, name text) partition by hash (id); -- [!code ++]
create table users_p0 partition of users for values with (modulus 2, remainder 0); -- [!code ++]
create table users_p1 partition of users for values with (modulus 2, remainder 1); -- [!code ++]
```

Reylo refuses the migration, and prints the SQL that keeps your rows:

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

Generate the file with `--drop users`, then paste those lines around the generated DDL.

### Planner statistics

Changing a column's type drops its planner statistics. Until autovacuum analyzes the table again, Postgres has to guess row counts for conditions on that column.

So after any migration that changes a column's type, `reylo migrate deploy` runs `analyze <table> (<columns>)`. That refreshes the statistics at once, without blocking reads or writes.

### Concurrent deploys and rollbacks

Two deploys to the same database take turns, through a session advisory lock. Reylo polls `pg_try_advisory_lock` outside a transaction, so a waiting deploy never deadlocks a concurrent index build.

If an older release starts on a database that already ran newer migrations, `deploy` warns and runs nothing:

```terminal
$ reylo migrate deploy
! This database ran a migration these files don't have (20261201110000_add_bio.sql), so nothing will run
```

Edited migrations and split histories are still refused, and `reylo migrate status` still exits 1.

## Schema `schema.sql`

Declare your database in plain SQL. Reylo Migrate diffs and migrates:

| Category | Objects |
| --- | --- |
| Tables | Tables, columns, constraints, exclusion constraints, and partial or expression indexes |
| Computed columns | Stored generated columns and identity columns |
| Views | Views and materialized views |
| Routines and triggers | Functions, procedures, aggregates, table triggers, and event triggers |
| Types and sequences | Enums, domains, composite types, range types, collations, and sequences |
| Partitioning | Declarative hash, range, and list partitions |
| Access and metadata | Row level security policies, grants, default privileges, and comments |
| Database objects | Extensions, publications, schemas, extended statistics, and rules |

### Enums and domains

Declare enums, domains, composite types, ranges, and collations:

```sql
create type mood as enum ('sad', 'ok', 'happy');
create domain email as text check (value like '%@%');
```

### Generated and identity columns

Declare identity columns and stored generated columns:

```sql
create table line_items (
  id bigint generated always as identity primary key,
  price numeric not null,
  qty integer not null,
  total numeric generated always as (price * qty) stored
);
```

An identity added to an existing column starts past the existing rows. If no index leads with that column, finding the highest value reads every row under a lock, so Reylo Migrate asks for `--blocking`.

### Exclusion constraints

Combine extensions like `btree_gist` with range types and GiST exclusion constraints:

```sql
create extension btree_gist;

create table bookings (
  room integer not null,
  during tstzrange not null,
  exclude using gist (room with =, during with &&)
);
```

### Partial and expression indexes

Reylo tracks each index's `where` predicate, expressions, and `include` columns:

```sql
create index users_unverified on users (created_at) where verified_at is null;
create unique index users_email_lower on users (lower(email));
```

### Materialized views

Declare a materialized view with its unique indexes:

```sql
create materialized view room_totals as
  select room, sum(total) as total from bookings group by room;
create unique index room_totals_room on room_totals (room);
```

### Functions and triggers

Declare SQL and PL/pgSQL functions, procedures, custom aggregates, and table and event triggers:

```sql
create function touch() returns trigger language plpgsql as $$
begin new.updated_at := now(); return new; end $$;

create trigger users_touch before update on users
  for each row execute function touch();
```

### Partitioned tables

Declare a `hash`, `range`, or `list` partitioned table with its partitions:

```sql
create table events (
  id bigint generated always as identity,
  occurred_at timestamptz not null,
  primary key (id, occurred_at)
) partition by range (occurred_at);

create table events_2026 partition of events
  for values from ('2026-01-01') to ('2027-01-01');
```

Reylo also tracks attached partition indexes, and each partition's trigger overrides.

### Row level security

Enable row level security and declare policies beside your tables:

```sql
alter table documents enable row level security;
create policy documents_own on documents
  using (owner_id = current_setting('app.user_id')::integer);
```

Edit a policy in `schema.sql`:

`reylo/schema.sql`:

```sql
create policy docs_read on docs for select to reader using (owner_name = current_user); -- [!code --]
create policy docs_read on docs for select to reader, writer using (owner_name = current_user or body is null); -- [!code ++]
```

Reylo writes a migration that drops the policy and creates it again:

`reylo/migrations/20261106120000_writers_read.sql`:

```sql
drop policy docs_read on docs;
create policy docs_read on docs for select to reader, writer using (owner_name = current_user or body is null);
```

### Grants and comments

Declare grants, default privileges, and comments:

```sql
grant select on room_totals to reporting;
alter default privileges in schema public grant select on tables to reporting;
comment on column users.verified_at is 'When they confirmed their email';
```

Roles belong to the server. Neither `schema.sql` nor a migration can create one. On a new server, create each role your grants name before you deploy:

```sql
create role reporting nologin;
```

### Extensions and publications

Declare extensions and logical replication publications:

```sql
create extension pg_trgm;
create publication app_changes for table users, orders;
```

Some objects are compared by name only, or not at all. Write their changes by hand:

| Handling | Postgres objects |
| --- | --- |
| Name only | Text search configurations and dictionaries, operators, operator classes, operator families, conversions, and user casts |
| Not diffed | Security labels, text search parsers and templates, custom procedural languages, transforms, access methods, user mappings, TimescaleDB hypertable metadata, and what you add to an extension's tables, such as a policy or an index |
| Not checked by `status` or `deploy` | Your own tables in an extension's schema, such as `pgmq`. `migrate dev` and `migrate deploy --dry-run` check them |

Tables an extension creates in its own schema are left alone, like a `pgmq` queue. Reylo only diffs one that `schema.sql` or a migration creates.

## Shadow databases and configuration

Reylo Migrate tests migrations on throwaway shadow databases before they reach production.

### Preflight dry runs

Run `reylo migrate deploy --dry-run` in CI to check for drift, test pending migrations, and flag locks or drops:

```terminal
$ reylo migrate deploy --dry-run --url $PROD_URL
✓ This database matches its migrations
✓ The migrations match reylo/schema.sql
✓ Tested 1 pending migration:
    · 20261124235900_tidy_users.sql
      ! It checks every row of users while it blocks reads and writes to it
      ! It drops users.bio, which holds a value in 1403 rows on this database
      ✗ It fails on this database: 8 rows break users_plan_check
        List the rows:
          select * from users where not (plan = ANY (ARRAY['free'::text, 'pro'::text]));

✗ The deploy would fail on rows in this database
  Fix the rows, or the migration if no database has run it, then try again:
    reylo migrate deploy --dry-run
```

A dry run checks live rows against every new constraint, and prints a `select` that lists the ones that break it. If an earlier migration writes rows that a later constraint checks, the dry run warns instead. It fails on a migration that blocks writes while reading every row, unless the migration has a [`-- blocks writes:`](https://reylo.dev/docs/migrate/usage#table-rewrites) comment.

To type-check or build your app against the schema the deploy leaves, put the command after `--`:

```sh
reylo migrate deploy --dry-run -- next build
```

### Shadow databases

Commands that diff or test a schema create throwaway databases with `create database`, so your role needs `CREATEDB`. Running `reylo migrate deploy`, `reylo migrate status`, or `reylo db wipe` creates none.

Reylo keeps up to 32 of them on the server, so later runs replay only new migrations. If your role can't create databases, point [`shadow_url`](https://reylo.dev/docs/configuration#shadow_url) at a Postgres server of the same version:

`.reylo.yaml`:

```yaml
# a local Postgres 18 server for a hosted Postgres 18 database
shadow_url: postgres://localhost:5433/postgres
```

Every command refuses statements that reach past a shadow database. Those change a role, a database, a tablespace, or a server setting.

Reylo doesn't look inside `do` blocks. Shadows run them on your server, unless `shadow_url` points elsewhere.

### Hosted Postgres

What to know about each host:

- **[Supabase](https://reylo.dev/docs/supabase):** Reylo leaves out Supabase's own objects. It tracks your foreign keys to `auth.users` and your changes to the `supabase_realtime` publication. Connect directly or through the session pooler on port 5432, never the transaction pooler on port 6543. To create `pg_cron`, connect directly, so the shadow can be named `contrib_regression` briefly.
- **[Neon](https://reylo.dev/docs/neon):** Neon's roles have `CREATEDB` for shadow databases. Point `direct_url` at `DATABASE_URL_UNPOOLED`, not a `-pooler` host.
- **[Prisma Postgres](https://reylo.dev/docs/prisma-postgres):** Its role can create shadow databases. Reylo leaves the platform's `prisma_postgres` extension alone. Point `direct_url` at `db.prisma.io`, not `pooled.db.prisma.io`.
- **[Aurora DSQL](https://reylo.dev/docs/aurora-dsql#shadow-clusters):** Reylo creates temporary shadow clusters in your region, writes one DDL statement per file, and builds indexes with `create index async`.
- **Azure Database for PostgreSQL:** List each extension your migrations create in the server's `azure.extensions` parameter.
- **Timescale Cloud:** Refuses `create database`, so point `shadow_url` at a `timescale/timescaledb-ha` server.

### Postgres configuration

Every Postgres migration setting in `.reylo.yaml` is optional:

`.reylo.yaml`:

```yaml
migrate:
  # read desired SQL from a command instead of reylo/schema.sql
  schema: $(cat schema/tables.sql schema/policies.sql)

  # skip external objects with * and ? globs
  exclude:
    tables: [public.sync_state, public.etl_*]
    triggers: [public.orders.audit_*]

  # skip the non-blocking pre-check on split CHECK and SET NOT NULL migrations
  strict_checks: false
```

What each one does:

- **[`migrate.schema`](https://reylo.dev/docs/configuration#migrateschema):** A command that prints your schema, read in memory instead of `reylo/schema.sql`. A `deploy` never runs it. A `deploy --dry-run` does.
- **[`migrate.exclude`](https://reylo.dev/docs/configuration#migrateexclude):** Objects to leave alone. Names can use `*` and `?`. Exclude a partitioned table together with its partitions.
- **[`migrate.strict_checks`](https://reylo.dev/docs/configuration#migratestrict_checks):** Defaults to `true`. Override it per command with `--no-strict-checks` or `--strict-checks`.

Postgres supports seven keys under `migrate.exclude`:

| Key | Naming format |
| --- | --- |
| `schemas` | Schema name (`analytics`) |
| `tables` | Schema-qualified table, view, or sequence (`public.etl_*`) |
| `triggers` | Schema- and table-qualified trigger (`public.orders.audit_*`) |
| `functions` | Schema-qualified function, matching all overloads (`public.sync_*`) |
| `procedures` | Schema-qualified procedure (`public.cleanup_*`) |
| `publications` | Publication name (`internal_pub`) |
| `event_triggers` | Event trigger name (`ddl_audit`) |

## Programmatic API (preview)

Run pending migrations from your app's code as it starts, with `migrate()`.

### In-process client deploys

Pass your app's `pg` (`Pool` or `Client`) or postgres.js 4+ client directly to `migrate()`:

`postgres.js`:

```ts
import postgres from "postgres";
import { migrate } from "reylo";

// postgres.js 4 or later
const sql = postgres(process.env.DATABASE_URL!);
await migrate(sql);
```

**pg**:

```ts
import pg from "pg";
import { migrate } from "reylo";

const pool = new pg.Pool({ connectionString: process.env.DATABASE_URL! });
await migrate(pool);
```

The same deploy engine runs in WebAssembly on Node, Bun, and Deno. You don't need the CLI in production.

How it runs on a Postgres client:

- **Direct connection:** A deploy holds a session advisory lock, so connect directly, not through a transaction pooler. Neon `-pooler`, Supabase port 6543, Prisma Postgres `pooled.db.prisma.io`, PlanetScale port 6432, and Xata `-pooler` are refused before connecting. If any other transaction pooler keeps the lock, the run fails at the end, and names the `pg_terminate_backend` query that clears it.
- **Bundled migrations:** Reylo's plugins for Vite, Rollup, Rolldown, esbuild, Bun, Next.js (`withReylo`), and webpack or Rspack (`reylo/webpack`) bundle your migrations.
- **Client limits:** Don't pass `pg-native`, or a postgres.js client with `transform.column` or `transform.row`.
- **Startup:** Instances that start together take turns behind the lock. If newer migrations already ran, an older release warns and runs nothing.

### CLI-backed deploys

To run the `reylo` CLI on `direct_url`, call `migrate()`. For another Postgres URL, call `migrate({ url })`:

`server.ts`:

```ts
import { migrate } from "reylo";

// runs reylo migrate deploy on direct_url
const ran = await migrate();

// or target another Postgres URL directly
await migrate({ url: process.env.PRODUCTION_URL });
```

Both resolve to the names of the migrations they applied. If the deploy is refused, they reject.

Keep `reylo/` (or your [`dir`](https://reylo.dev/docs/configuration#dir)) beside your app, with `reylo` and its `@reylosql/engine-<platform>` package. If `.reylo.yaml` or the `reylo` executable is elsewhere, set `REYLO_CONFIG` or `REYLO_ENGINE_PATH`:

```sh
REYLO_CONFIG=/srv/app/.reylo.yaml       # project file; dir resolves relative to it
REYLO_ENGINE_PATH=/opt/reylo/bin/reylo  # reylo binary instead of the platform package
```
