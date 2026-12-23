# Postgres

> SQL-first Postgres migrations with concurrent indexes, strict checks, RLS policies, triggers, views, partitions, and shadow-DB dry runs.

[Reylo Migrate](https://reylo.dev/docs/migrate) is a standalone native CLI that diffs your Postgres `schema.sql` into plain SQL migrations, with no Node or TypeScript required:

What it handles for Postgres (see the [tool comparison](https://reylo.dev/docs/migrate/compare)):

- **Concurrent indexes and non-blocking constraints.** Generates `CREATE INDEX CONCURRENTLY` and splits `NOT VALID` constraints across files. Deploy locks cap at 500 ms with automatic retries.
- **Strict checks and live-row dry runs.** Prepends non-blocking pre-checks to catch bad rows before DDL runs. Dry runs check live rows and print copyable `SELECT` queries for violations.
- **RLS, triggers, and views.** Diffs RLS policies, triggers, views, materialized views, functions, partitions, enums, domains, exclusion constraints, and extensions.
- **Explicit drops, renames, and drift checks.** Refuses silent drops and lossy casts until named with `--drop` or `--rename`. Shadow checks catch schema drift before deploy.

Supported setups:

| | |
| --- | --- |
| Install | Standalone native binary (Homebrew, curl, PowerShell, Scoop, or npm) |
| Postgres versions | 14 to 19 |
| Connection | Direct Postgres URL in `DATABASE_URL` or [`direct_url`](https://reylo.dev/docs/configuration#direct_url), never a transaction pooler |
| Shadow databases | `CREATE DATABASE` on your server (cached up to 32), or [`shadow_url`](https://reylo.dev/docs/configuration#shadow_url) |
| Hosted platforms | [Supabase](https://reylo.dev/docs/supabase), [Neon](https://reylo.dev/docs/neon), [Prisma Postgres](https://reylo.dev/docs/prisma-postgres), [Aurora DSQL](https://reylo.dev/docs/aurora-dsql), Azure, and Timescale Cloud |
| Programmatic API | Optional in-process WebAssembly `migrate(client)` for JS/TS (`pg` or postgres.js 4+), or CLI-backed `migrate()` |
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

Point `DATABASE_URL` at your development Postgres database, then initialize migrations from it:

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

Pass `--schema` to read specific schemas. Commit the `reylo/` directory to version control, or change its path with [`dir`](https://reylo.dev/docs/configuration#dir).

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

Edit the generated SQL directly whenever you need data backfills:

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

Commit the migration with `reylo.lock` and deploy to production (see [workflows](https://reylo.dev/docs/migrate/usage) and the [CLI reference](https://reylo.dev/docs/migrate/cli)):

```terminal
$ reylo migrate deploy
Applying to postgres://db.example.com/app
  ✓ 20261104140347_add_bio.sql  applied · 12 ms
✓ Applied 1 migration
```

## Non-blocking migrations (preview)

Reylo Migrate writes Postgres migrations to avoid long locks on live tables.

### Concurrent indexes

Adding an index to an existing table builds it with `concurrently`, without blocking writes:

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

Changing an existing index, primary key, or unique constraint builds the replacement beside the old one first. Once the new index is ready, Reylo swaps it into place and drops the old one. Some changes must drop the old index first, such as a partial index over a column changing type. If that index is unique (including primary keys and unique constraints), Reylo rebuilds it in the same transaction, along with any index built between the drop and the rebuild. Those builds block writes and require `--blocking`; other non-unique indexes rebuild with `concurrently` in the next file.

If a deploy is killed during a concurrent build or drop, Postgres keeps running it in the background:

- **Still running:** The next `reylo migrate deploy` waits behind the session's lock, then records the migration and continues. A role's `lock_timeout` or `statement_timeout` stops the wait and names the process. Running `--dry-run` reports the index and process with a `pg_cancel_backend()` query to stop it.
- **Finished:** Once Postgres completes the build or drop, the next deploy records the migration without running it again and continues.
- **Failed or cancelled:** An unfinished build leaves the index invalid, so the next deploy drops it and builds it again. An unfinished drop is finished and recorded.

### Strict checks and split constraints

Adding a `CHECK` constraint with a plain `alter table` scans every row under `ACCESS EXCLUSIVE`, blocking reads and writes. Adding it `not valid` skips that scan, but Postgres still checks it on every later `update`, even one that touches another column:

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

Tightening an existing check is worse, because file 1 drops the old validated check before validation fails. Reylo splits `CHECK`, `FOREIGN KEY`, and `SET NOT NULL` changes across two files. For `CHECK` and `SET NOT NULL`, it also prepends a non-blocking row check. Tightening `price numeric not null check (price >= 0)` to `check (price > 0)` writes two migrations:

```terminal
$ reylo migrate new tighten_price
✓ Wrote reylo/migrations/20261208204530_tighten_price.sql
✓ Wrote reylo/migrations/20261208204531_tighten_price_2.sql
  ~ changed constraint products_price_check on products
```

File 1 checks existing rows without blocking writes before touching the constraint, and file 2 validates it:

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

With a `price = 0` row in the table, `reylo migrate deploy` fails on file 1 before altering the table, keeping the existing check and printing a query to list violating rows:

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

- **Separate transactions release the exclusive lock first:** Each migration file runs in one transaction, and Postgres keeps every lock until commit. Putting both statements in one file would hold file 1's `ACCESS EXCLUSIVE` lock across the scan. Splitting lets file 2 validate under `SHARE UPDATE EXCLUSIVE` without blocking writes. On 3-million-row tables, split files blocked writes for 0 ms versus up to a second for single-file changes.
- **File 2 is still needed after the row check:** A concurrent write between the `select` and `add … not valid` can slip past the pre-check. Until `validate constraint` finishes, Postgres marks the constraint unproven, so a later `set not null` cannot skip its scan.

Strict checks also cover `SET NOT NULL`, which Reylo splits through a `not valid` check on `col is distinct from null`. To skip the extra read on a large table you've already checked, pass `--no-strict-checks` or set [`migrate.strict_checks: false`](https://reylo.dev/docs/configuration#migratestrict_checks):

```terminal
$ reylo migrate new tighten_price --no-strict-checks
✓ Wrote reylo/migrations/20261208203627_tighten_price.sql
✓ Wrote reylo/migrations/20261208203628_tighten_price_2.sql
  ~ changed constraint products_price_check on products

» Backfill existing rows before add constraint … not valid. Postgres checks it on every row update, even of other columns, and keeps it if validation fails.
```

Reylo skips the pre-check automatically in three cases:

- **Same-file schema changes:** The file adds, renames, or retypes the column. Reylo also skips when the file changes a referenced function, type, or extension.
- **Forced row-level security:** The table uses `FORCE ROW LEVEL SECURITY`, which could hide violating rows from the `select`.
- **Volatile or sequence calls:** The check expression calls a volatile function or a sequence function.

For live JSON Schema or union checks, widen the check first and deploy readers accepting both shapes. Switch writers, backfill old rows, and tighten the check in a later migration. Exclusion constraints block writes while scanning existing rows, so `new` requires `--blocking`.

### Lock timeouts and retries

During `deploy`, every migration runs with `set local lock_timeout = '500ms'`. If a table lock is busy, the statement gives up quickly instead of queuing application queries behind a long transaction.

Reylo rolls back the transaction, backs off, and retries up to 10 times. If every attempt times out, the error lists the oldest open transactions from `pg_stat_activity`. Set your own `set local lock_timeout` inside a migration to wait longer.

### Enum values

Postgres cannot use a new enum label in the transaction that ran `alter type … add value`. If a change adds and uses a label, Reylo splits `alter type … add value` into its own migration first. Removing or reordering enum labels recreates the type and converts its columns.

### Table rewrites and lossy types

A column change that rewrites a Postgres table blocks reads and writes for the full copy. Reylo refuses table rewrites until you pass `--blocking`:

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

Type changes with no Postgres cast, like `integer` to `interval`, are refused because values would convert through text. Converting between enum types still converts by label.

### Partitioned table rebuilds

Postgres cannot convert a plain table into a partitioned table in place. The same applies to making a partitioned table plain or changing its partition key:

`reylo/schema.sql`:

```sql
create table users (id integer primary key, name text); -- [!code --]
create table users (id integer primary key, name text) partition by hash (id); -- [!code ++]
create table users_p0 partition of users for values with (modulus 2, remainder 0); -- [!code ++]
create table users_p1 partition of users for values with (modulus 2, remainder 1); -- [!code ++]
```

Reylo refuses the migration and prints the exact SQL to keep existing rows:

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

Changing a column's type drops its Postgres planner statistics. Until autovacuum analyzes the table again, the query planner has to guess row counts for conditions on that column.

After any migration that changes a column's type, `reylo migrate deploy` automatically runs `analyze <table> (<columns>)`. That refreshes planner statistics immediately without blocking reads or writes.

### Concurrent deploys and rollbacks

Two `deploy` runs targeting the same Postgres database serialize with a session advisory lock. Reylo polls `pg_try_advisory_lock` outside a transaction so concurrent index builds never deadlock against waiting sessions.

Deploys are rollback-safe. If an older release starts against a database that already ran newer migrations, `deploy` warns and runs nothing:

```terminal
$ reylo migrate deploy
! This database ran a migration these files don't have (20261201110000_add_bio.sql), so nothing will run
```

Edited migrations and split histories are still refused, and `reylo migrate status` still exits 1.

## Schema `schema.sql`

Declare your Postgres database in plain SQL. Reylo Migrate diffs and migrates these Postgres object kinds:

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

Declare Postgres enums and domains in `schema.sql` alongside composite types, ranges, and collations:

```sql
create type mood as enum ('sad', 'ok', 'happy');
create domain email as text check (value like '%@%');
```

### Generated and identity columns

Declare `generated always as identity` and `generated always as (…) stored` columns in `schema.sql`:

```sql
create table line_items (
  id bigint generated always as identity primary key,
  price numeric not null,
  qty integer not null,
  total numeric generated always as (price * qty) stored
);
```

Adding an identity to an existing column starts its sequence past existing rows. Where no index already leads with that column, finding the highest value reads every row under a lock. Reylo Migrate asks for `--blocking` then.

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

Every index tracks `where` predicates, functional expressions, and `include` columns:

```sql
create index users_unverified on users (created_at) where verified_at is null;
create unique index users_email_lower on users (lower(email));
```

### Materialized views

Define materialized views alongside their unique indexes:

```sql
create materialized view room_totals as
  select room, sum(total) as total from bookings group by room;
create unique index room_totals_room on room_totals (room);
```

### Functions and triggers

Declare SQL and PL/pgSQL functions, procedures, and custom aggregates alongside table and event triggers:

```sql
create function touch() returns trigger language plpgsql as $$
begin new.updated_at := now(); return new; end $$;

create trigger users_touch before update on users
  for each row execute function touch();
```

### Partitioned tables

Declare `hash`, `range`, or `list` partitioned tables and their child partitions in SQL:

```sql
create table events (
  id bigint generated always as identity,
  occurred_at timestamptz not null,
  primary key (id, occurred_at)
) partition by range (occurred_at);

create table events_2026 partition of events
  for values from ('2026-01-01') to ('2027-01-01');
```

Reylo tracks attached partition indexes and partition-level trigger overrides alongside the parent table.

### Row level security

Enable row level security and declare policies right beside your tables:

```sql
alter table documents enable row level security;
create policy documents_own on documents
  using (owner_id = current_setting('app.user_id')::integer);
```

Editing a policy in `schema.sql` writes a migration to replace it:

`reylo/schema.sql`:

```sql
create policy docs_read on docs for select to reader using (owner_name = current_user); -- [!code --]
create policy docs_read on docs for select to reader, writer using (owner_name = current_user or body is null); -- [!code ++]
```

Reylo emits the `drop policy` and `create policy` statements together:

`reylo/migrations/20261106120000_writers_read.sql`:

```sql
drop policy docs_read on docs;
create policy docs_read on docs for select to reader, writer using (owner_name = current_user or body is null);
```

### Grants and comments

Track object privileges, default privileges, and `comment on` descriptions:

```sql
grant select on room_totals to reporting;
alter default privileges in schema public grant select on tables to reporting;
comment on column users.verified_at is 'When they confirmed their email';
```

Roles belong to the Postgres server, so neither `schema.sql` nor a migration can create one. Create each role your grants name on a new server before deploying:

```sql
create role reporting nologin;
```

### Extensions and publications

Manage extensions and logical replication publications in `schema.sql`:

```sql
create extension pg_trgm;
create publication app_changes for table users, orders;
```

A few Postgres kinds are compared by name only or skipped, so write their changes by hand:

| Handling | Postgres objects |
| --- | --- |
| Name only | Text search configurations and dictionaries, operators, operator classes, operator families, conversions, and user casts |
| Not diffed | Security labels, text search parsers and templates, custom procedural languages, transforms, access methods, user mappings, and TimescaleDB hypertable metadata |

## Shadow databases and configuration

Reylo Migrate verifies migrations on throwaway Postgres shadow databases before touching production.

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

A dry run checks live rows against every new constraint and prints a `select` query for any violating rows. When an earlier data migration writes rows that a later constraint checks, the dry run warns instead. A migration that blocks writes while reading every row fails the dry run unless it includes [`-- blocks writes:`](https://reylo.dev/docs/migrate/usage#table-rewrites).

Type-check and build your app against the post-deploy shadow schema by passing a command after `--`:

```sh
reylo migrate deploy --dry-run -- next build
```

### Shadow databases

Commands that diff or test schemas create throwaway databases with `create database`, so your role needs `CREATEDB`. Running `reylo migrate deploy`, `reylo migrate status`, or `reylo db wipe` uses no shadow database.

Reylo caches up to 32 shadow databases on the server so later runs replay only new migrations. If your role cannot create databases, point [`shadow_url`](https://reylo.dev/docs/configuration#shadow_url) at a Postgres server of the same version:

`.reylo.yaml`:

```yaml
# a local Postgres 18 server for a hosted Postgres 18 database
shadow_url: postgres://localhost:5433/postgres
```

Every command refuses statements that escape a shadow database. That covers roles, databases, and tablespaces as well as server settings.

Because Reylo does not inspect `do` blocks, shadows run them on your server unless `shadow_url` points elsewhere.

### Hosted Postgres

Reylo Migrate accounts for the differences across hosted Postgres providers:

- **[Supabase](https://reylo.dev/docs/supabase):** Excludes Supabase's built-in platform objects while tracking your `auth.users` foreign keys and `supabase_realtime` publication changes. Connect via the direct connection or session pooler on port 5432, never the transaction pooler on port 6543. Creating `pg_cron` requires the direct connection so the shadow can use `contrib_regression` briefly.
- **[Neon](https://reylo.dev/docs/neon):** Neon roles include `CREATEDB` for shadow databases. Point `direct_url` at `DATABASE_URL_UNPOOLED` instead of a `-pooler` host.
- **[Prisma Postgres](https://reylo.dev/docs/prisma-postgres):** Leaves the platform's `prisma_postgres` extension alone, and its role can create shadow databases. Point `direct_url` at `db.prisma.io` instead of `pooled.db.prisma.io`.
- **[Aurora DSQL](https://reylo.dev/docs/aurora-dsql#shadow-clusters):** Creates temporary shadow clusters in your region, splits DDL into one statement per file, and builds indexes with `create index async`.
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

How these Postgres settings behave:

- **[`migrate.schema`](https://reylo.dev/docs/configuration#migrateschema):** Reads desired SQL from a command in memory instead of `reylo/schema.sql`. Running `deploy` never invokes the command, while `deploy --dry-run` does.
- **[`migrate.exclude`](https://reylo.dev/docs/configuration#migrateexclude):** Skips external objects matching `*` and `?` globs. Exclude a partitioned table together with its partitions.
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

Run pending Postgres migrations from application code at startup with `migrate()`.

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

The same deploy engine runs in WebAssembly across Node, Bun, and Deno. Your deployment needs no native CLI binary.

What to know when passing a Postgres client:

- **Direct connection required:** A deploy holds a session advisory lock, so connect directly instead of through a transaction pooler. Neon `-pooler`, Supabase port 6543, Prisma Postgres `pooled.db.prisma.io`, PlanetScale port 6432, and Xata `-pooler` are refused before connecting. A run through any other transaction pooler that keeps its lock fails at the end and names the `pg_terminate_backend` query to clear it.
- **Bundled migrations:** Reylo bundles migrations with Vite, Rollup, and Rolldown. Plugins for esbuild, Bun, Next.js `withReylo`, and `reylo/webpack` on webpack or Rspack bundle them too.
- **Client limits:** Pass a standard `pg` client, never `pg-native`, and a postgres.js client without `transform.column` or `transform.row`.
- **Rollback-safe startup:** Concurrent app instances take turns behind the advisory lock. An older release warns and runs nothing if newer migrations already ran.

### CLI-backed deploys

Call `migrate()` or `migrate({ url })` to invoke the `reylo` CLI against `direct_url` or another Postgres URL:

`server.ts`:

```ts
import { migrate } from "reylo";

// runs reylo migrate deploy on direct_url
const ran = await migrate();

// or target another Postgres URL directly
await migrate({ url: process.env.PRODUCTION_URL });
```

Both forms resolve to the names of the migrations applied and reject with any deploy refusal.

Keep `reylo/` (or [`dir`](https://reylo.dev/docs/configuration#dir)) beside your app along with `reylo` and its `@reylosql/engine-<platform>` package. Set `REYLO_CONFIG` or `REYLO_ENGINE_PATH` to locate `.reylo.yaml` or the `reylo` executable elsewhere:

```sh
REYLO_CONFIG=/srv/app/.reylo.yaml       # project file; dir resolves relative to it
REYLO_ENGINE_PATH=/opt/reylo/bin/reylo  # reylo binary instead of the platform package
```
