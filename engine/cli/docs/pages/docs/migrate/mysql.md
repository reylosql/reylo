# MySQL

> SQL-first MySQL migrations with LOCK=NONE table-copy guards, single-ALTER batching, atomic trigger swaps, strict-mode deploys, and live-row dry runs.

[Reylo Migrate](https://reylo.dev/docs/migrate) is a standalone native CLI that diffs your MySQL `schema.sql` into plain SQL migrations, with no Node or TypeScript required:

What it handles for MySQL (see the [tool comparison](https://reylo.dev/docs/migrate/compare)):

- **Shadow-probed `LOCK=NONE` table-copy guards.** Probes every change on a shadow database for `LOCK=NONE` and `LOCK=SHARED`. Blocking table copies are refused until you pass `--blocking`.
- **Single-`ALTER` batching and strict-mode deploys.** Combines changes to one table into a single `ALTER TABLE`. Deploys run in strict mode and keep zero values on `AUTO_INCREMENT` columns.
- **Atomic trigger swaps, views, and events.** Swaps triggers under `LOCK TABLES` so concurrent writes never miss them. Tracks views, routines, and events alongside generated columns and `CHECK` constraints. Partitions and grants are diffed too.
- **Live-row dry runs and drift checks.** Dry runs check pending constraints against live rows and print `SELECT` queries for violations. Drops and ambiguous renames require `--drop` or `--rename`.

Supported setups:

| | |
| --- | --- |
| Install | Standalone native binary (Homebrew, curl, PowerShell, Scoop, or npm) |
| MySQL versions | 8.0.38 or later; tested on 8.0.38 and 8.4 |
| Connection URL | A `mysql://` or `mariadb://` URL in `DATABASE_URL` or [`direct_url`](https://reylo.dev/docs/configuration#direct_url) |
| Shadow databases | `CREATE DATABASE` on your server, or a separate server via [`shadow_url`](https://reylo.dev/docs/configuration#shadow_url) |
| Hosted MySQL | [PlanetScale](https://reylo.dev/docs/planetscale) and managed MySQL using `shadow_url` |
| Programmatic API | Optional in-process WebAssembly `migrate(pool)` for JS/TS (`mysql2`), or CLI-backed `migrate()` |
| Query typing | Optional TypeScript type inference for `.sql` queries ([MySQL queries](https://reylo.dev/docs/mysql)) |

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

Point `DATABASE_URL` at your development MySQL database, then initialize migrations from it:

```terminal
$ export DATABASE_URL=mysql://root@localhost:3306/app
$ reylo migrate init
✓ Initialized reylo/ from mysql://root@localhost:3306/app
  reylo/
  ├── schema.sql          this database's schema
  ├── migrations/
  │   └── init.sql        same schema, recorded as run here
  └── reylo.lock          the order the migrations run in
```

Commit `reylo/` to version control, or change its path with [`dir`](https://reylo.dev/docs/configuration#dir). Edit `reylo/schema.sql` to add a column:

`reylo/schema.sql`:

```sql
create table users (
  id int auto_increment primary key,
  email varchar(255) not null -- [!code --]
  email varchar(255) not null, -- [!code ++]
  bio text -- [!code ++]
);
```

Generate the migration from your schema diff:

```terminal
$ reylo migrate new add_bio
✓ Wrote reylo/migrations/20261104140347_add_bio.sql
  + column users.bio
```

Edit the generated SQL file directly whenever you also need data backfills:

`20261104140347_add_bio.sql`:

```sql
alter table users add column bio text;
```

Apply the migration to your development database and update the lockfile:

```terminal
$ reylo migrate dev
Applying to mysql://root@localhost:3306/app
  ✓ 20261104140347_add_bio.sql  applied · 6 ms
✓ Wrote reylo/reylo.lock
```

Commit the migration and `reylo/reylo.lock`, then deploy to production:

```terminal
$ reylo migrate deploy
Applying to mysql://app@db.example.com:3306/app
  ✓ 20261104140347_add_bio.sql  applied · 14 ms
✓ Applied 1 migration
```

## Locks, table copies, and DDL commits

MySQL commits every DDL statement implicitly and copies entire tables while blocking writes on many `ALTER TABLE` changes. Reylo Migrate checks for blocking table copies when generating migrations and enforces strict mode on deploy.

### Blocking table copies

When you run `reylo migrate new`, Reylo tests every `ALTER TABLE` on a shadow database with `LOCK=NONE` first. If MySQL refuses, Reylo probes `LOCK=SHARED` to confirm whether MySQL copies or scans the table while blocking writes.

Changes that block writes are refused until you pass `--blocking`:

- Most column type changes, such as widening `int` to `bigint`
- Removing a value from an `ENUM` column
- Adding a foreign key to an existing table
- Repartitioning a table anew or reorganizing range partitions

Changing a column's type triggers the guard:

`reylo/schema.sql`:

```sql
create table payments (
  id int auto_increment primary key,
  amount int not null -- [!code --]
  amount bigint not null -- [!code ++]
);
```

Pass `--blocking` only when the table is small enough to pause writes:

```terminal
$ reylo migrate new widen_amount
✗ This migration rewrites payments, copying every row while it blocks writes to it
  On a large table, writes wait until it finishes.
  To avoid copying the table, add a new column, fill it in batches, then swap the two, each in its own migration.
  Allow blocking writes if the table is small:
    reylo migrate new widen_amount --blocking

Nothing was changed.

$ reylo migrate new widen_amount --blocking
✓ Wrote reylo/migrations/20261104150000_widen_amount.sql
  ~ column payments.amount

  ! It rewrites payments, copying every row while it blocks writes to it
```

For large tables, add a new column and backfill it in batches. Swap the columns in a later migration.

Running `reylo migrate deploy` asks your production server too, since its version or settings can change the answer:

```terminal
$ reylo migrate deploy
Applying to mysql://app@db.example.com:3306/app
  ✗ 20261104150500_utf8mb4_posts.sql  not applied

✗ Migration 20261104150500_utf8mb4_posts.sql would block writes to posts on this server
  MySQL says: LOCK=NONE is not supported for this operation. Try LOCK=SHARED.
  On a large table, writes wait until it finishes.
  If the table is small, say so at the top of the file, then deploy again:
    -- blocks writes: posts
    reylo migrate deploy
```

Adding the comment leaves the lock checksum unchanged. Reylo checks migrations with a single statement. It skips:

- Empty tables, and tables the same deploy creates or renames
- Statements that set `LOCK` themselves or rename the table

If Reylo can't ask, the migration runs as written with a warning. That happens:

- On Vitess and PlanetScale
- If your user can't `SELECT` from the table
- If a router sends Reylo's second connection to a different server
- If the migration has a `/*!80000 … */` version comment

The check has a few limits:

- **Another session is altering the table**, or one linked to it by a foreign key. A change that blocks writes can pass the check.
- **The check loses its connection.** MySQL may make the change, so the deploy stops. Run `reylo migrate deploy --dry-run` to see what was applied, then `reylo migrate history push` to record it.
- **An `ALTER TABLE` changes nothing**, such as dropping an index and adding it back. It runs with `LOCK=NONE`, which stops a replica that can't accept it. Setting `shadow_url` doesn't prevent this, but the `-- blocks writes` comment does.

### Combined table changes

MySQL commits each DDL statement on its own, so each generated migration holds one schema change. Reylo combines a table's column, index, and check edits with its table options in one `ALTER TABLE`:

`20261104151000_update_users.sql`:

```sql
alter table users
  drop index old_name_idx,
  modify column full_name varchar(200) not null,
  add column joined_on date,
  add key full_name_idx (full_name),
  comment='Active accounts';
```

Foreign keys reference another table, so each foreign key runs in its own `ALTER TABLE` statement. Drops run before referenced table changes, and additions run after both tables are ready.

### Strict mode and auto-increment

During `reylo migrate deploy`, every `ALTER TABLE` runs in strict mode, whatever the server's `sql_mode`. Values a new column type cannot hold fail the migration instead of truncating.

Each `ALTER TABLE` also enables `NO_AUTO_VALUE_ON_ZERO`, so adding `AUTO_INCREMENT` keeps existing `0` values instead of renumbering them. Making a nullable column `NOT NULL AUTO_INCREMENT` emits a separate `NOT NULL` step first, failing on `NULL` rows.

### Trigger swaps

MySQL has no `CREATE OR REPLACE TRIGGER`. Dropping and recreating a trigger normally leaves a gap where writes run without it.

When a trigger changes, Reylo locks the table and replaces the trigger and any `FOLLOWS` triggers atomically:

`20261104152000_update_orders_audit.sql`:

```sql
lock tables orders write;
drop trigger orders_audit_2;
drop trigger orders_audit_1;
create trigger orders_audit_1 before update on orders for each row set new.updated_at = utc_timestamp(3);
create trigger orders_audit_2 before update on orders for each row follows orders_audit_1 set new.revision = old.revision + 1;
unlock tables;
```

Writes wait for the lock and then run with the updated triggers in place.

### Partition changes

Appending a `RANGE` or `LIST` partition runs in place with `ADD PARTITION` and copies no rows:

`20261104153000_add_2028_partition.sql`:

```sql
alter table measurements add partition (partition p2028 values less than (2029) engine = innodb);
```

Splitting a range partition before `MAXVALUE` emits `REORGANIZE PARTITION`, copying only the affected partitions under `--blocking`. Repartitioning a table anew also requires `--blocking`.

Removing a partition deletes its rows and is refused until `--drop` names it ([Drops](https://reylo.dev/docs/migrate/usage#drops)):

```terminal
$ reylo migrate new drop_2026 --drop measurements.p2026
✓ Wrote reylo/migrations/20261104154000_drop_2026.sql
  ! Drops the partition measurements.p2026 and its rows
```

### Failed migrations

A migration that fails says whether MySQL undid it:

```terminal
$ reylo migrate deploy
✗ The migration 20260101000000_change.sql failed and was rolled back
  Duplicate entry '11' for key 't.n'
  Nothing was recorded, so the next deploy runs it again.
```

MySQL can't undo everything, such as a row written to a MyISAM table. The message then says what to check before you deploy again.

### Interrupted deploys and executable comments

MySQL commits DDL before the history row is written to `__reylo_migrations`. If a deploy drops mid-migration, the next deploy refuses instead of re-running it.

Recover an interrupted deploy in two steps:

1. If the migration held a non-schema change that did not run, run it with `reylo run --file`.
2. Run `reylo migrate history push` to record the migration if its change landed, or clear it to run again.

Statements wrapped in MySQL executable comments like `/*!50001 ... */` run as written. Reylo checks every migration both with and without each comment's text so version-gated clauses stay valid.

Concurrent deploys serialize through MySQL's `GET_LOCK`, scoped to the database name, so parallel startups take turns. If a database already ran newer migrations from a later build, `deploy` warns and runs nothing.

## Schema `schema.sql`

Declare your MySQL schema in `reylo/schema.sql`. Reylo Migrate compares and migrates:

| Object | What Reylo Migrate tracks |
| --- | --- |
| Tables and constraints | Columns, primary keys, unique keys, foreign keys, `CHECK` constraints, and table options |
| Enums and generated columns | `ENUM` and `SET` columns, plus `VIRTUAL` and `STORED` generated columns |
| Indexes | Standard, `UNIQUE`, prefix, functional, `FULLTEXT`, `SPATIAL`, and `INVISIBLE` indexes |
| Views and routines | Views, triggers with `FOLLOWS` ordering, stored functions, procedures, and scheduled events |
| Partitions | `RANGE`, `RANGE COLUMNS`, `LIST`, `LIST COLUMNS`, `HASH`, and `KEY` partitions |
| Privileges and comments | Table, view, column, and routine grants, plus table and column comments |

### Tables, enums, and generated columns

Table definitions keep column attributes, `ENUM` or `SET` lists, and `CHECK` constraints. Table options such as `ENGINE`, `DEFAULT CHARSET`, and `ROW_FORMAT` stay in sync too:

`reylo/schema.sql`:

```sql
create table orders (
  id bigint auto_increment primary key,
  status enum('draft', 'paid', 'refunded') not null default 'draft',
  flags set('gift', 'expedited', 'insured') not null default '',
  subtotal decimal(12, 2) not null,
  tax decimal(12, 2) not null,
  total decimal(12, 2) generated always as (subtotal + tax) stored,
  email_domain varchar(255) generated always as (substring_index(customer_email, '@', -1)) virtual,
  customer_email varchar(255) not null,
  constraint orders_subtotal_nonneg check (subtotal >= 0)
) engine=InnoDB default charset=utf8mb4 collate=utf8mb4_0900_ai_ci row_format=DYNAMIC comment='Customer orders';
```

Changing a column between plain, `VIRTUAL`, and `STORED` drops and recreates it with dependent checks and indexes. Converting a stored column to or from a generated column warns of data loss.

### Indexes

Every MySQL index kind is tracked in `schema.sql`. Prefix lengths, expressions, and `INVISIBLE` indexes work alongside `FULLTEXT` and `SPATIAL` indexes:

`reylo/schema.sql`:

```sql
create table articles (
  id bigint auto_increment primary key,
  slug varchar(255) not null,
  title text not null,
  body text not null,
  location point not null srid 4326,
  unique key articles_slug_prefix (slug(64)),
  key articles_lower_slug ((lower(slug))) invisible,
  fulltext key articles_search (title, body) with parser ngram,
  spatial key articles_location (location)
);
```

Toggling an index between `VISIBLE` and `INVISIBLE` emits `ALTER INDEX` in place. Adding multiple `FULLTEXT` indexes splits each extra one into its own `ALTER TABLE`, as InnoDB requires. Changing a spatial column's `SRID` drops its `SPATIAL` index first.

### Views, routines, triggers, and events

Views update in place with `CREATE OR REPLACE VIEW`. Each view keeps its `ALGORITHM`, `DEFINER`, and `SQL SECURITY` settings plus `WITH CHECK OPTION`. Stored functions, procedures, and triggers are diffed alongside scheduled events:

`reylo/schema.sql`:

```sql
create view paid_orders as
  select id, total, customer_email from orders where status = 'paid';

create function order_fee(amount decimal(12, 2)) returns decimal(12, 2) deterministic
  return round(amount * 0.029, 2);

create procedure archive_paid_before(in cutoff datetime)
begin
  insert into archived_orders select * from orders where status = 'paid' and created_at < cutoff;
end;

create trigger orders_audit_1 before update on orders for each row
  set new.updated_at = utc_timestamp();

create trigger orders_audit_2 before update on orders for each row follows orders_audit_1
  set new.revision = old.revision + 1;

create event prune_sessions on schedule every 1 day do
  delete from sessions where expires_at < utc_timestamp();
```

MySQL has no `CREATE OR REPLACE` for routines or events, so changed ones drop and recreate in place. Write changes by hand for any routine, trigger, or event created under a different `sql_mode` than the server's.

### Partitions

Declare `RANGE`, `LIST`, or `HASH` and `KEY` partitions directly on your tables. Both `RANGE COLUMNS` and `LIST COLUMNS` work too:

`reylo/schema.sql`:

```sql
create table measurements (
  id bigint not null,
  taken_on date not null,
  reading double not null,
  primary key (id, taken_on)
) partition by range (year(taken_on)) (
  partition p2026 values less than (2027),
  partition p2027 values less than (2028)
);
```

Reylo diffs partition lists in place when MySQL allows it, rather than rebuilding the table.

### Grants and comments

Grants on tables, views, and columns are tracked alongside routine grants and comments:

`reylo/schema.sql`:

```sql
grant select on paid_orders to 'reporting'@'%';
grant select, update (status) on orders to 'worker'@'%' with grant option;
grant execute on procedure archive_paid_before to 'worker'@'%';
```

Consecutive grants or revokes on one object to one account combine into a single statement. Server accounts belong to the server, not the database, so create each account before deploying grants that name it.

Non-admin accounts see only their own grants unless they can read MySQL's privilege tables:

```sql
grant select on mysql.tables_priv to 'app'@'%';
grant select on mysql.columns_priv to 'app'@'%';
grant select on mysql.procs_priv to 'app'@'%';
```

## Shadow databases and preflight checks

Every command except `deploy`, `status`, and `db wipe` replays migrations on throwaway shadow databases to verify changes.

### Preflight dry runs

Run `reylo migrate deploy --dry-run` in CI before deploying. It tests pending migrations on shadow databases and changes nothing in your target database:

```terminal
$ reylo migrate deploy --dry-run --url $PROD_URL
✓ This database matches its migrations
✓ The migrations match reylo/schema.sql
✓ Tested 1 pending migration:
    · 20261124235900_tidy_users.sql
      ! It blocks writes to users while it reads every row
      ! It drops users.bio, which holds a value in 1403 rows on this database
      ✗ It fails on this database: 8 rows break users_plan_check
        List the rows:
          select * from users where not (plan in ('free','pro'));

✗ The deploy would fail on rows in this database
  Fix the rows, or the migration if no database has run it, then try again:
    reylo migrate deploy --dry-run
```

Shadow databases are made on the same server by default, so they reach its replicas too. Set [`shadow_url`](https://reylo.dev/docs/configuration#shadow_url) to keep them off production.

Use it if a replica runs another MySQL version or storage engine. A migration that replica can't run stops it, and so can an `ALTER TABLE` that changes nothing, such as dropping an index and adding it back.

A dry run runs these preflight checks:

- Confirms your target database matches its recorded migration history and `reylo/schema.sql`
- Fails on write-blocking copies or scans missing [`-- blocks writes:`](https://reylo.dev/docs/migrate/usage#table-rewrites); flags column or table drops with non-null row counts
- Checks existing rows against new constraints and prints a copyable `SELECT` query for violating rows
- Warns when an earlier data migration writes rows that a later constraint checks

If MySQL leaves a lock check or shadow run unanswered, the dry run warns that it is unchecked instead of skipping or guessing. Warnings still exit `0` unless existing rows fail a check or a write-blocking migration lacks `-- blocks writes:`. An interruption while replaying migrations still exits `1`; re-run on a quieter server for the full verdict. Running `reylo migrate new` prints the same lock-check warning and still writes the draft.

Pass a build command after `--` to type-check your application against the schema the deploy leaves:

```sh
reylo migrate deploy --dry-run -- next build
```

### Shadow setup and PlanetScale

By default, Reylo creates shadow databases on your MySQL server with `CREATE DATABASE`. Your MySQL user needs the `CREATE` privilege on every database.

Managed servers that refuse `CREATE DATABASE` need a separate shadow server. On [PlanetScale](https://reylo.dev/docs/planetscale), point [`shadow_url`](https://reylo.dev/docs/configuration#shadow_url) at a plain MySQL 8.4 server:

`.reylo.yaml`:

```yaml
shadow_url: mysql://root@127.0.0.1:3306/app
```

Shadow replays parse every statement as MySQL reads it. Unless `shadow_url` points to a separate server, Reylo refuses writes targeting another database on the same server.

It also refuses unparseable non-read statements naming another database, and any `schema.sql` or migration qualifying names like `app.users`.

### Configuration and exclusions

Read your desired schema from a command instead of `reylo/schema.sql` with [`migrate.schema`](https://reylo.dev/docs/configuration#migrateschema):

`.reylo.yaml`:

```yaml
migrate:
  schema: $(cat schema/tables.sql schema/views.sql)
```

Leave unmanaged objects out of diffs and resets with [`migrate.exclude`](https://reylo.dev/docs/configuration#migrateexclude). MySQL accepts unqualified names with `*` and `?` globs under five keys:

`.reylo.yaml`:

```yaml
migrate:
  exclude:
    tables: [sync_state, etl_*]
    triggers: [audit_*]
    functions: [legacy_*]
    procedures: [ops_*]
    events: [nightly_*]
```

Reylo automatically ignores history tables from other migration tools ([`reylo migrate init`](https://reylo.dev/docs/migrate/cli#init)) plus online schema-change artifacts:

| Tool | Automatically excluded |
| --- | --- |
| PlanetScale and Vitess | `_vt_hld_…` and `_vt_vrp_…` tables kept after online DDL |
| `gh-ost` | `_<table>_ghc`, `_<table>_ghk`, and `_<table>_del` cut-over tables |
| `pt-online-schema-change` and LHM | Triggers left on your tables by interrupted runs |

## Programmatic API (preview)

Run locked migrations from your application code at startup with `migrate` from `reylo`.

### Client deploys

Pass a `mysql2` pool or connection to run `reylo migrate deploy` in-process through WebAssembly:

`server.ts`:

```ts
import mysql from "mysql2/promise";
import { migrate } from "reylo";

const pool = mysql.createPool(process.env.DATABASE_URL!);
const ran = await migrate(pool);
```

This runs on Node, Bun, and Deno with both the promise and callback `mysql2` APIs. No `reylo` binary is needed in production.

Bundler plugins embed your locked migrations automatically when you pass a client:

- **Vite:** add `reylo()` from `reylo/vite` to your Vite config.
- **Rollup and Rolldown:** add Reylo's bundler plugin to your config.
- **esbuild:** pass Reylo's esbuild plugin to your build.
- **Bun:** pass Reylo's Bun plugin to `Bun.build`.
- **Next.js:** wrap your config with `withReylo`.
- **webpack and Rspack:** add `rule()` from `reylo/webpack`.

Call `migrate()` or `migrate({ url })` to run the `reylo` CLI directly instead:

`deploy.ts`:

```ts
import { migrate } from "reylo";

const ran = await migrate({ url: process.env.PRODUCTION_URL });
```

CLI-backed calls read `reylo/` from disk at run time and require `reylo` plus its `@reylosql/engine-<platform>` package installed.

### Connections and rollbacks

Connect directly to MySQL rather than through a transaction pooler. A deploy holds one session for `GET_LOCK` serialization and strict-mode settings.

Two `mysql2` client configurations are refused at runtime:

- **Open transactions:** passing a connection inside an open transaction fails, since MySQL DDL would commit it implicitly.
- **Custom `queryFormat`:** passing a client with a custom `queryFormat` fails, since it would rewrite each migration's SQL.

Older builds still start after an app rollback. When the database has already run newer migrations than your bundle contains, `migrate(pool)` warns and returns `[]`.
