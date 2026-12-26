# MySQL

> SQL-first MySQL migrations with LOCK=NONE table-copy guards, single-ALTER batching, atomic trigger swaps, strict-mode deploys, and live-row dry runs.

[Reylo Migrate](https://reylo.dev/docs/migrate) is a standalone CLI. It diffs your MySQL `schema.sql` into plain SQL migrations, with no Node or TypeScript:

What it does on MySQL (see the [tool comparison](https://reylo.dev/docs/migrate/compare)):

- **Table-copy checks.** Tries every change on a shadow database with `LOCK=NONE` and `LOCK=SHARED`. A table copy that blocks writes is refused until you pass `--blocking`.
- **Combined table changes.** Puts a table's column, index, and check changes in one `ALTER TABLE`. Deploys run in strict mode, and keep zero values in `AUTO_INCREMENT` columns.
- **Triggers, views, and events.** Swaps a trigger under `LOCK TABLES`, so no write misses it. Also tracks routines, generated columns, `CHECK` constraints, partitions, and grants.
- **Dry runs on live rows.** Checks pending constraints against your rows, and prints a `SELECT` that lists the bad ones. Drops and ambiguous renames need `--drop` or `--rename`.

Supported setups:

| | |
| --- | --- |
| Install | Standalone native binary (Homebrew, curl, PowerShell, Scoop, or npm) |
| MySQL versions | 8.0.38 or later; tested on 8.0.38 and 8.4 |
| Connection URL | A `mysql://` or `mariadb://` URL in `DATABASE_URL` or [`direct_url`](https://reylo.dev/docs/configuration#direct_url) |
| Shadow databases | `CREATE DATABASE` on your server, or a separate server via [`shadow_url`](https://reylo.dev/docs/configuration#shadow_url) |
| Hosted MySQL | [PlanetScale](https://reylo.dev/docs/planetscale) and managed MySQL using `shadow_url` |
| Programmatic API | Optional. Call `migrate(pool)` to run inside your JS/TS app through WebAssembly (`mysql2`), or `migrate()` to run the CLI |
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

Point `DATABASE_URL` at your development database, then start your migrations from it:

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

Commit `reylo/` to version control. To move it, set [`dir`](https://reylo.dev/docs/configuration#dir). Then add a column in `reylo/schema.sql`:

`reylo/schema.sql`:

```sql
create table users (
  id int auto_increment primary key,
  email varchar(255) not null -- [!code --]
  email varchar(255) not null, -- [!code ++]
  bio text -- [!code ++]
);
```

Generate the migration:

```terminal
$ reylo migrate new add_bio
✓ Wrote reylo/migrations/20261104140347_add_bio.sql
  + column users.bio
```

A backfill needs its own file, since MySQL commits each DDL statement on its own. The generated migration is plain SQL:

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

MySQL commits every DDL statement by itself. Many `ALTER TABLE` changes copy the whole table and block writes meanwhile. Reylo Migrate checks for those copies when it writes a migration, and deploys in strict mode.

### Blocking table copies

Running `reylo migrate new` tries every `ALTER TABLE` on a shadow database with `LOCK=NONE`. If MySQL refuses, Reylo tries `LOCK=SHARED`, to confirm whether the change copies or scans the table while blocking writes.

Changes that block writes are refused until you pass `--blocking`:

- Most column type changes, such as widening `int` to `bigint`
- Removing a value from an `ENUM` column
- Adding a foreign key to an existing table
- Repartitioning a table, or reorganizing range partitions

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

Running `reylo migrate deploy` asks your production server too. Its version or settings can change the answer:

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

Adding the comment doesn't change the lock's checksum. On deploy, Reylo only checks a migration that holds a single statement. It skips:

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

MySQL commits each DDL statement by itself, so each generated migration holds one schema change. Reylo puts a table's column, index, check, and option changes in one `ALTER TABLE`:

`20261104151000_update_users.sql`:

```sql
alter table users
  drop index old_name_idx,
  modify column full_name varchar(200) not null,
  add column joined_on date,
  add key full_name_idx (full_name),
  comment='Active accounts';
```

Each foreign key gets its own `ALTER TABLE`, since it references another table. It's dropped before the referenced table changes, and added after both tables are ready.

### Strict mode and auto-increment

On `reylo migrate deploy`, every `ALTER TABLE` runs in strict mode, whatever the server's `sql_mode`. A value the new type can't hold fails the migration instead of being truncated.

Each `ALTER TABLE` also runs with `NO_AUTO_VALUE_ON_ZERO`, so adding `AUTO_INCREMENT` keeps existing `0`s instead of renumbering them. Making a nullable column `NOT NULL AUTO_INCREMENT` takes a separate `NOT NULL` step first, which fails on a `NULL`.

### Trigger swaps

MySQL has no `CREATE OR REPLACE TRIGGER`. Dropping and recreating a trigger normally leaves a gap where writes run without it.

When a trigger changes, Reylo locks the table while it replaces the trigger and any `FOLLOWS` triggers:

`20261104152000_update_orders_audit.sql`:

```sql
lock tables orders write;
drop trigger orders_audit_2;
drop trigger orders_audit_1;
create trigger orders_audit_1 before update on orders for each row set new.updated_at = utc_timestamp(3);
create trigger orders_audit_2 before update on orders for each row follows orders_audit_1 set new.revision = old.revision + 1;
unlock tables;
```

Writes wait for the lock, then run with the new triggers.

### Partition changes

Adding a partition at the end of a `RANGE` or `LIST` table runs in place with `ADD PARTITION`. It copies no rows:

`20261104153000_add_2028_partition.sql`:

```sql
alter table measurements add partition (partition p2028 values less than (2029) engine = innodb);
```

Splitting a range partition before `MAXVALUE` uses `REORGANIZE PARTITION`. It copies only the affected partitions, and needs `--blocking`. Repartitioning a whole table needs it too.

Removing a partition deletes its rows. It's refused until you name it with `--drop` ([Drops](https://reylo.dev/docs/migrate/usage#drops)):

```terminal
$ reylo migrate new drop_2026 --drop measurements.p2026
✓ Wrote reylo/migrations/20261104154000_drop_2026.sql
  ! Drops the partition measurements.p2026 and its rows
```

### Failed migrations

If a migration fails, the error says whether MySQL undid it:

```terminal
$ reylo migrate deploy
✗ The migration 20260101000000_change.sql failed and was rolled back
  Duplicate entry '11' for key 't.n'
  Nothing was recorded, so the next deploy runs it again.
```

MySQL can't undo everything, such as a row written to a MyISAM table. The message then says what to check before you deploy again.

### Interrupted deploys and executable comments

MySQL commits DDL before the history row is written to `__reylo_migrations`. If a deploy is cut off mid-migration, the next one is refused. It doesn't run the migration again.

Recover an interrupted deploy in two steps:

1. If the migration held a change to something other than the schema, and it didn't run, run it with `reylo run --file`.
2. Run `reylo migrate history push`. It records the migration if its change landed, or clears it to run again.

Statements in an executable comment, like `/*!50001 ... */`, run as written. Reylo checks each migration both with the comment's text and without it.

Deploys to one database take turns, through MySQL's `GET_LOCK` on the database's name. If a later build already ran newer migrations, `deploy` warns and runs nothing.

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

Reylo tracks column attributes, `ENUM` and `SET` lists, and `CHECK` constraints. It also tracks table options, such as `ENGINE`, `DEFAULT CHARSET`, and `ROW_FORMAT`:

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

Changing a column between plain, `VIRTUAL`, and `STORED` drops it and creates it again, with the checks and indexes that depend on it. Converting a stored column to or from a generated column warns of data loss.

### Indexes

Reylo tracks every kind of MySQL index, including prefix, expression, `INVISIBLE`, `FULLTEXT`, and `SPATIAL` indexes:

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

Making an index `VISIBLE` or `INVISIBLE` runs `ALTER INDEX` in place. If you add several `FULLTEXT` indexes, each one after the first gets its own `ALTER TABLE`, as InnoDB requires. Changing a spatial column's `SRID` drops its `SPATIAL` index first.

### Views, routines, triggers, and events

A changed view is replaced in place with `CREATE OR REPLACE VIEW`. It keeps its `ALGORITHM`, `DEFINER`, `SQL SECURITY`, and `WITH CHECK OPTION`. Reylo also diffs functions, procedures, triggers, and scheduled events:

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

MySQL has no `CREATE OR REPLACE` for routines or events, so a changed one is dropped and created again. If a routine, trigger, or event was created under a different `sql_mode` than the server's, write its changes by hand.

### Partitions

Declare `RANGE`, `LIST`, `HASH`, or `KEY` partitions on your tables. Both `RANGE COLUMNS` and `LIST COLUMNS` work too:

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

Reylo changes partitions in place when MySQL allows it, instead of rebuilding the table.

### Grants and comments

Reylo tracks comments, and grants on tables, views, columns, and routines:

`reylo/schema.sql`:

```sql
grant select on paid_orders to 'reporting'@'%';
grant select, update (status) on orders to 'worker'@'%' with grant option;
grant execute on procedure archive_paid_before to 'worker'@'%';
```

Consecutive grants to one account on one object become a single statement. So do consecutive revokes. Accounts belong to the server, not the database. Create each one before you deploy a grant that names it.

An account that isn't an admin sees only its own grants, unless it can read MySQL's privilege tables:

```sql
grant select on mysql.tables_priv to 'app'@'%';
grant select on mysql.columns_priv to 'app'@'%';
grant select on mysql.procs_priv to 'app'@'%';
```

## Shadow databases and preflight checks

Every command except `deploy`, `status`, and `db wipe` replays your migrations on throwaway shadow databases.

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

Shadow databases are made on the same server by default, so they reach its replicas too. To keep them off production, set [`shadow_url`](https://reylo.dev/docs/configuration#shadow_url). Do that if a replica runs another MySQL version or storage engine. A migration that replica can't run stops it. So can an `ALTER TABLE` that changes nothing, such as dropping an index and adding it back.

What a dry run checks:

- Confirms your database matches its recorded migration history and `reylo/schema.sql`
- Fails on a copy or a scan that blocks writes without a [`-- blocks writes:`](https://reylo.dev/docs/migrate/usage#table-rewrites) comment
- Flags a dropped column or table, with its count of non-null rows
- Checks existing rows against new constraints, and prints a `SELECT` that lists the bad ones
- Warns when an earlier data migration writes rows that a later constraint checks

If MySQL doesn't answer a lock check or a shadow run, the dry run warns that it's unchecked. How it exits:

- **With warnings only,** it exits `0`.
- **On a failure,** it exits `1`. That includes rows that fail a check, and a migration that blocks writes with no `-- blocks writes:` comment.
- **When a replay is interrupted,** it exits `1` too. Run it again on a quieter server.

Running `reylo migrate new` prints the same lock-check warning, and still writes the draft.

To type-check your app against the schema the deploy leaves, put the build command after `--`:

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

Reylo parses each statement as MySQL reads it. Unless `shadow_url` points to a separate server, it refuses a write to another database on the same server.

It also refuses a statement it can't parse that names another database, unless it's a read. And it refuses a `schema.sql` or a migration that qualifies names, like `app.users`.

### Configuration and exclusions

To read your schema from a command instead of `reylo/schema.sql`, set [`migrate.schema`](https://reylo.dev/docs/configuration#migrateschema):

`.reylo.yaml`:

```yaml
migrate:
  schema: $(cat schema/tables.sql schema/views.sql)
```

To leave objects out of diffs and resets, set [`migrate.exclude`](https://reylo.dev/docs/configuration#migrateexclude). MySQL takes five keys. Names are unqualified, and can use `*` and `?`:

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

Reylo already ignores other migration tools' history tables ([`reylo migrate init`](https://reylo.dev/docs/migrate/cli#init)), and what online schema changes leave behind:

| Tool | Automatically excluded |
| --- | --- |
| PlanetScale and Vitess | `_vt_hld_…` and `_vt_vrp_…` tables kept after online DDL |
| `gh-ost` | `_<table>_ghc`, `_<table>_ghk`, and `_<table>_del` cut-over tables |
| `pt-online-schema-change` and LHM | Triggers left on your tables by interrupted runs |

## Programmatic API (preview)

Run your locked migrations from your app's code as it starts, with `migrate` from `reylo`.

### Client deploys

Pass a `mysql2` pool or connection to run the deploy inside your app, through WebAssembly:

`server.ts`:

```ts
import mysql from "mysql2/promise";
import { migrate } from "reylo";

const pool = mysql.createPool(process.env.DATABASE_URL!);
const ran = await migrate(pool);
```

It runs on Node, Bun, and Deno, with `mysql2`'s promise or callback API. You don't need the `reylo` binary in production.

When you pass a client, Reylo's bundler plugins embed your locked migrations:

- **Vite:** add `reylo()` from `reylo/vite` to your Vite config.
- **Rollup and Rolldown:** add Reylo's bundler plugin to your config.
- **esbuild:** pass Reylo's esbuild plugin to your build.
- **Bun:** pass Reylo's Bun plugin to `Bun.build`.
- **Next.js:** wrap your config with `withReylo`.
- **webpack and Rspack:** add `rule()` from `reylo/webpack`.

To run the `reylo` CLI instead, call `migrate()` or `migrate({ url })`:

`deploy.ts`:

```ts
import { migrate } from "reylo";

const ran = await migrate({ url: process.env.PRODUCTION_URL });
```

These read `reylo/` from disk at run time. They need `reylo` and its `@reylosql/engine-<platform>` package installed.

### Connections and rollbacks

Connect directly to MySQL, not through a transaction pooler. A deploy holds one session for `GET_LOCK` and its strict-mode settings.

Reylo refuses two kinds of `mysql2` client:

- **One inside an open transaction.** MySQL's DDL would commit it.
- **One with a custom `queryFormat`.** It would rewrite each migration's SQL.

After a rollback, an older build still starts. If the database already ran newer migrations than your bundle contains, `migrate(pool)` warns and returns `[]`.
