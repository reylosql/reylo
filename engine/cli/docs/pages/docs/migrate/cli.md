# CLI

> The reylo migrate and reylo db commands, each with its flags, what it prints and what it refuses.

Reylo Migrate is two groups of commands, one for migrations and one for a development database.

Some commands only run in development:

> **Development only.** The `migrate dev`, `db push`, `db reset`, and `db wipe` commands refuse to run in CI. That's anywhere `CI` is set to anything but `false`, `0`, or an empty value. They refuse a [protected database](https://reylo.dev/docs/migrate/cli#protect) too.

## `reylo migrate`

The commands that write, check, and run migrations:

```terminal
Usage: reylo migrate <command> [flags]

Commands:
  init                     Start migrations from this database
    --schema <name>        A schema to read; repeat for more (Postgres; all by
                           default)
  new <name>               Write the next migration, from schema.sql or this
                           database
    --drop <names>         Allow dropping these tables, columns or partitions
    --rename <old>=<new>   Mark a table or column as renamed
    --blocking             Allow a statement that blocks writes while it reads
                           every row
    -a, --allow            Allow new schema lint findings for this change
    --no-strict-checks     Skip the pre-check before split Postgres check
                           constraints
  dev                      Apply pending migrations, rewinding if needed (may
                           drop data), and write the lock
  deploy                   Run what the lock lists, with no shadow database
    --dry-run              Try it on a shadow database, without running it here
      -- <command>         Then run the command, such as your build, typed
                           against that shadow
    --no-drift-check       Don't check the database for changes outside its
                           migrations, for one shared with another app
  status                   Check that this database and the files are in step
  lock                     Write the lock from this database's history
  release                  Free this database from an interrupted run (Aurora
                           DSQL, Turso Cloud)
  history push             Record the migrations this database's schema has
  history pull             Write the migrations this database ran into files

Flags:
  --url <url>              Use this database instead of direct_url
  --json                   Print the result as one JSON object
  -h, --help               Print this help

Exit codes:
  0  It worked, and nothing is out of step
  1  A migration is pending, was refused, or failed
  2  Can't reach the database, or can't read the command
```

### `init`

Starts your migrations from an existing database:

```terminal
$ reylo migrate init
✓ Initialized reylo/ from postgres://localhost:5432/app
  reylo/
  ├── schema.sql          this database's schema
  ├── migrations/
  │   └── init.sql        same schema, recorded as run here
  └── reylo.lock          the order the migrations run in
```

On an empty database:

```terminal
$ reylo migrate init
✓ Initialized reylo/ for an empty database
  reylo/
  ├── schema.sql          empty: declare your tables here
  ├── migrations/
  └── reylo.lock
» No migrations yet
  To write the first migration:
    reylo migrate new <name>
```

It reads every schema. If Reylo's own SQL can't reproduce your schema exactly, it uses the database's dump instead. On Postgres, that needs `pg_dump` of your server's version or newer.

It leaves out its own history table, and those of other migration tools:

| Tool | Table |
| --- | --- |
| Prisma 8 | `config`, `contract`, `ledger`, and `signatures`, in its `prisma` schema on Postgres |
| Prisma 7 | `_prisma_migrations` |
| Drizzle Kit | `__drizzle_migrations`, in its `drizzle` schema on Postgres |
| Knex | `knex_migrations`, `knex_migrations_lock` |
| Kysely | `kysely_migration`, `kysely_migration_lock` |
| node-pg-migrate | `pgmigrations` |
| Sequelize | `SequelizeMeta` |
| MikroORM | `mikro_orm_migrations` |
| Rails, Ecto, golang-migrate, dbmate | `schema_migrations`, and Rails' `ar_internal_metadata` |
| Flyway | `flyway_schema_history` |
| Liquibase | `DATABASECHANGELOG`, `DATABASECHANGELOGLOCK` |
| goose | `goose_db_version` |
| SQLx | `_sqlx_migrations` |
| Diesel | `__diesel_schema_migrations` |
| Alembic | `alembic_version` |
| Django | `django_migrations` |
| Entity Framework Core | `__EFMigrationsHistory` |
| Atlas | `atlas_schema_revisions`, in its schema of that name on Postgres |
| Wrangler, on D1 | `d1_migrations`, or the name its `migrations_table` gives it |

It also leaves out what other tools keep in your database:

| Tool | What it keeps |
| --- | --- |
| PlanetScale and Vitess | The `_vt_hld_…` and `_vt_vrp_…` tables kept after a schema change |
| gh-ost | `_<table>_ghc`, `_<table>_ghk` and its cut-over sentry |
| pt-online-schema-change, LHM | The triggers an interrupted run leaves on your table |
| AWS DMS, Qlik Replicate | The `awsdms_` and `attrep_` tables, functions and event triggers |
| Hasura | `hdb_catalog`, and its triggers on your tables |
| Bucardo, Slony, Zero | Their schemas, and Bucardo's and Slony's triggers on your tables |
| Neon | `neon_migration` and `public.health_check` |
| Litestream | `_litestream_seq` and `_litestream_lock` |
| D1 and Durable Objects | Cloudflare's `_cf_` tables |

List any other tool's objects under [`migrate.exclude`](https://reylo.dev/docs/configuration#migrateexclude).

On Supabase, it leaves out what every new Supabase database has, such as the `supabase_realtime` publication. It still writes your changes to that publication, and each table's own grants:

`reylo/schema.sql`:

```sql
alter default privileges in schema public revoke select on tables from anon;

create table profiles (
  id uuid not null,
  username text,
  constraint profiles_pkey primary key (id),
  constraint profiles_username_key unique (username)
);

alter table profiles add constraint profiles_id_fkey foreign key (id) references auth.users(id) on delete cascade;

alter publication supabase_realtime set table only profiles;

grant all on table profiles to authenticated, service_role;

grant delete, insert, maintain, references, trigger, truncate, update on table profiles to anon;
```

### `new`

Writes the next migration by diffing `reylo/schema.sql` against your existing migrations. Edit `schema.sql`:

`reylo/schema.sql`:

```sql
create table users (
  id integer primary key,
  email text not null -- [!code --]
  email text not null, -- [!code ++]
  bio text -- [!code ++]
);
```

Generate the migration:

```terminal
$ reylo migrate new add_bio
✓ Wrote reylo/migrations/20261104140347_add_bio.sql
  + added column users.bio
```

The file is plain SQL. Edit it to add data changes:

`reylo/migrations/20261104140347_add_bio.sql`:

```sql
alter table users add column bio text;
```

What `new` does:

- **Shadow diff:** Replays your migrations on a shadow database, compares the result with `schema.sql`, and writes the difference as a new migration. Without `schema.sql`, it diffs your development database in [schemaless mode](https://reylo.dev/docs/migrate/usage#schemaless-mode).
- **Dev sync check:** Refuses to run if your development database ran a migration that's since been edited or deleted, such as one from another branch. Run `reylo migrate dev` first.
- **First migration:** Creates an empty `reylo.lock` for `reylo migrate dev` to fill.

Pass a flag to confirm [drops](https://reylo.dev/docs/migrate/usage#drops), [renames](https://reylo.dev/docs/migrate/usage#column-renames), or [blocking rewrites](https://reylo.dev/docs/migrate/usage#table-rewrites):

| Flag | Allows |
| --- | --- |
| `--drop <names>` | Dropping the named tables, columns, or partitions, or a lossy type change |
| `--rename <old>=<new>` | Renaming a table or column, so its rows are kept |
| `--blocking` | Statements that block writes while scanning or copying every row |
| `-a`, `--allow` | New schema lint findings, for this change only |
| `--no-strict-checks` | Skipping the Postgres row pre-check before split `CHECK` and `SET NOT NULL` constraints |

Confirm each change on the command line:

```terminal
$ reylo migrate new drop_bio --drop users.bio
$ reylo migrate new rename_title --rename posts.title=heading
$ reylo migrate new widen_amount --blocking
```

Both `migrate new` and `db push` refuse new structural findings, and warn on two Postgres types. To allow every new finding and silence the warnings for one change, pass `--allow` or `-a`:

```sh
reylo migrate new events --allow
reylo db push --allow
```

For `deploy --dry-run`, `reylo migrate new --allow` writes a header line for each rule it allowed:

`reylo/migrations/20261220120000_events.sql`:

```sql
-- allow: missing-primary-key
create table events (payload text not null);
```

In a migration you write by hand, add the same `-- allow: <rule>` header, one line per rule. The five structural rules refuse new findings. The two Postgres type rules only warn:

- **`missing-primary-key`:** A table with no primary key. Checked on every database.
- **`duplicate-index`:** A redundant non-unique index. Checked on every database. SQLite and libSQL compare ordinary indexes, and expression or partial indexes whose stored definitions match. They don't catch all equivalent SQL. MySQL compares visible `BTREE` indexes with named columns.
- **`int-key`:** An auto-numbered column narrower than `bigint`. Not checked on SQLite or Turso.
- **`unindexed-foreign-key`:** A foreign key with no matching index. Not checked on MySQL. The key's columns must lead the index, in any order, as named columns and not expressions.
  - **SQLite and libSQL** also check the parent's collation.
  - **Postgres** also checks the lookup's comparison operator and collation, and that the indexed type needs no conversion. A plain `bigint` index can't serve a `numeric` parent. On a partitioned table, indexes on every referencing partition are enough.
  - **Filtered indexes** count on Postgres and SQL Server if the filter is `IS NOT NULL` on one key column. No other filter counts.
  - **On Postgres, keys marked `NOT ENFORCED`** are skipped. Keys marked `NOT VALID` are still checked. Dry runs account for disabled action triggers on the parent.
- **`missing-referenced-table`:** A foreign key to a table `schema.sql` doesn't have. Checked only on SQLite and Turso. With foreign keys on, dropping a table can delete the rows that still reference it. Later inserts fail with `no such table`. Tables under `migrate.exclude` don't count.
- **`timestamp-without-time-zone`:** A Postgres `timestamp` column without a time zone. Only warns.
- **`json-not-jsonb`:** A Postgres `json` column instead of `jsonb`. Only warns.

How these rules apply to each command:

- **Dry runs:** Running `reylo migrate deploy --dry-run` checks the pending migrations together. A finding that no later migration fixes names the file that introduced it, even if its table or column was renamed since. Structural findings fail the dry run. The type rules only warn. No `deploy` flag skips these checks.
- **Watch mode:** With `--allow`, `reylo db push --watch` allows new findings on every save until the command stops.
- **Not checked:** A real `deploy` and `migrate dev` skip these rules. Findings you already had are ignored.
- **Other flags:** Passing `--allow` never allows drops or blocked writes. Passing `--force` still accepts only drops.
- **Whole project:** To silence rules in every migration, list them under [`migrate.allow`](https://reylo.dev/docs/configuration#migrateallow) in `.reylo.yaml`, or set it to `all`.

**Postgres**

New indexes and constraints never block writes while scanning rows:

- **Concurrent indexes:** New indexes build with `concurrently`. A changed index builds beside the old one before [swapping in](https://reylo.dev/docs/migrate/postgres#concurrent-indexes).
- **Split constraints:** New `CHECK`, `FOREIGN KEY`, and `SET NOT NULL` constraints split into two migrations: `NOT VALID` first, then `VALIDATE`.
- **Strict checks:** Split `CHECK` and `SET NOT NULL` migrations check your rows first, without blocking writes. To skip that, pass `--no-strict-checks` or set [`migrate.strict_checks: false`](https://reylo.dev/docs/configuration#migratestrict_checks). To turn it back on for one command, pass `--strict-checks`.
- **Blocking changes:** Table rewrites, exclusion constraints, and deferrable keys need `--blocking`. So does adding an identity to an unindexed column.
- **Lock retries:** A statement gives up on a busy lock after half a second, and the migration starts over.
- **Enum values:** Postgres can't use an enum value in the transaction that adds it. If your change also uses the new value, adding it gets its own file first.

**MySQL**

Reylo tests for table copies on a shadow database before it writes the file:

- **Blocking copies:** A change that copies a table while blocking writes needs `--blocking`. That includes most type changes, removed enum values, and [re-partitioned tables](https://reylo.dev/docs/migrate/mysql#locks-table-copies-and-ddl-commits).
- **Triggers:** A changed trigger is dropped and created again in one migration, under `lock tables`. No write runs without it.
- **Partitions:** Adding a partition at the end of a range or list table copies no rows. Removing one drops its rows, so it needs `--drop`, such as `--drop measurements.p2026`.

**SQLite**

Where SQLite's `ALTER TABLE` can't make a change, Reylo rebuilds the table:

- **Table rebuilds:** The [table rebuild](https://reylo.dev/docs/migrate/sqlite#table-rebuilds) is safe with foreign keys on. Rows, `rowid`, and dependent objects stay intact.
- **Single-transaction deploys:** Migrations run in a `BEGIN IMMEDIATE` write transaction. You don't need `--blocking`.

**SQL Server**

SQL Server support is in preview. A migration runs in one transaction with its history row, `GO`-separated batches included.

### `dev`

Applies pending migrations to your development database and writes the lock. It rewinds the database if needed, which may drop data:

```terminal
$ reylo migrate dev
Applying to postgres://localhost:5432/app
  ↺ 20261104120000_tags.sql   rewound: it isn't in the migrations
    ! Dropped tags (3 rows)
  ✓ 20261104130000_posts.sql  applied · 3 ms
✓ Wrote reylo/reylo.lock
```

Each time, it takes these steps:

1. **Compare** (your database): Reads what your database ran. Keeps it up to the point where it stops agreeing with your migrations, in the lock's order.
2. **Replay** (a shadow database): Runs the migrations it kept on a shadow database, to read the schema they make.
3. **Rewind** (your database): Changes your database back to that schema, undoing what it ran past that point.
4. **Run** (your database): Runs the migrations it hasn't run, as `reylo migrate deploy` will.
5. **Lock** (your files): Writes `reylo.lock`, listing what ran, in order.

It refuses a change made outside `schema.sql` and your migrations:

```terminal
$ reylo migrate dev
✗ This database was changed outside reylo/schema.sql and its migrations
    alter table users add column hotfix bigint;
  To keep it, add it to reylo/schema.sql, then write its migration:
    reylo migrate new <name>
  To undo it:
    reylo sql 'alter table users drop column hotfix;'
  To rebuild this database from the migrations, losing its rows:
    reylo db reset

Nothing was changed.
```

When nothing changed since its last run, it skips the shadow databases.

### `deploy`

Runs the lock's pending migrations in order, with no shadow database. Each runs in one transaction with its history row:

```terminal
$ reylo migrate deploy
Applying to postgres://db.example.com/app
  ✓ 20261104140347_add_bio.sql  applied · 12 ms
✓ Applied 1 migration
```

**Postgres**

- **Session reset:** Session settings reset between files, except custom settings such as `myapp.tenant`.
- **Planner statistics:** Changing a column's type drops its statistics. After any migration that does, Reylo runs `analyze <table> (<columns>)` to refresh them, without blocking reads or writes.

**MySQL**

- **Session reset:** Session and user variables reset between files.
- **Strict mode:** Table changes run in strict mode, whatever your `sql_mode`. A value that doesn't fit the new type fails the migration. A new `AUTO_INCREMENT` column keeps existing `0`s, and fails on `NULL`.
- **Implicit commits:** MySQL commits each schema change by itself, so a migration holds only one.
- **Executable comments:** Comments such as `/*!50001 … */` run as written. Reylo checks each migration both with their text and without it.
- **Interrupted runs:** A migration that was cut off is never run again automatically. If its change is one the schema doesn't show, like `truncate`, check whether it ran. If it didn't, run it with `reylo sql --file`. Then settle the history with `reylo migrate history push`.

**SQLite**

Each migration runs with its history row in a `BEGIN IMMEDIATE` write transaction. The same engine also runs inside your app, through WebAssembly ([programmatic API](https://reylo.dev/docs/migrate/sqlite#programmatic-api)).

**SQL Server**

Each migration runs in one transaction with its history row, including `GO`-separated batches.

It refuses to run in two cases:

- **On an edited schema file.** A `schema.sql` that doesn't match the lock's checksum.
- **On a database changed by hand.** Each deploy stores a fingerprint of the schema it leaves. A database that no longer matches it is refused, even for a hand-added index.

The refusal shows the change:

```terminal
$ reylo migrate deploy
✗ This database was changed outside its migrations
  + column users.hotfix bigint
  If a migration makes this change, record it here without running it:
    reylo migrate history push
  If none does, write one and run it in development, then record it here:
    reylo migrate new <name>
    reylo migrate dev
    reylo migrate history push
  See which migrations it matches:
    reylo migrate deploy --dry-run

Nothing was changed.
```

To deploy to a database shared with another app, pass `--no-drift-check`. It skips the check for changes made by hand. Edited, missing, or reordered migrations are still refused:

```terminal
$ reylo migrate deploy --no-drift-check
Applying to postgres://db.example.com/app
  ✓ 20261104140347_add_bio.sql  applied · 12 ms
✓ Applied 1 migration
```

How a shared database works:

- **Dry runs.** With `--dry-run`, pending migrations still run on a shadow, without comparing the database. The shadow never holds the other app's objects, so the two apps need distinct object names.
- **What's refused.** Your schema must stand alone. A database that holds another Reylo project's history is refused.
- **On MySQL,** a multi-statement `init.sql` is refused with this flag, because DDL commits per statement. Write the starting schema as one-statement migrations.
- **To replace an `init.sql` your MySQL databases already ran,** lock the new files with `reylo migrate dev --url <empty-db>`. Then run `reylo migrate history push --url <db>` on each of those databases.
- **After an interrupted MySQL deploy,** follow the recovery steps the refusal prints.
- **Before any `history push` on a shared MySQL database,** list the other app's objects under `migrate.exclude`. The command compares the whole database.

If the database ran every migration in your files plus newer ones after them, `deploy` warns and runs nothing:

```terminal
$ reylo migrate deploy
! This database ran a migration these files don't have (20261201110000_add_bio.sql), so nothing will run
```

A split history or an edited migration is still refused, and `reylo migrate status` still exits 1.

With `--dry-run`, it tries everything on shadow databases and runs nothing on yours. Run it in CI:

```terminal
$ reylo migrate deploy --dry-run
✓ This database matches its migrations
✓ The migrations match reylo/schema.sql
✓ Tested 1 pending migration:
    · 20261104140347_add_bio.sql
```

It reports what each pending migration blocks and drops, even one you wrote by hand. On Postgres and MySQL, a migration that blocks writes while reading every row fails without a [`-- blocks writes:`](https://reylo.dev/docs/migrate/usage#table-rewrites) comment:

`20261027110000_more.sql`:

```sql
create index events_kind_idx on events (kind);
```

Run the dry run:

```terminal
$ reylo migrate deploy --dry-run
✓ This database matches its migrations
✓ The migrations match reylo/schema.sql
✓ Tested 1 pending migration:
    · 20261027110000_more.sql
      ✗ builds an index on events while it blocks writes to it

✗ Migration 20261027110000_more.sql blocks writes to events while it reads every row
  On a large table, writes wait until it finishes.
  If only development ran it and it changes no rows, delete it, then take it off development and let Reylo write one that keeps writes running:
    reylo migrate dev
    reylo migrate new <name>
    reylo migrate dev
  If the table is small, say so at the top of the file:
    -- blocks writes: events
```

A constraint your rows already break also fails the dry run:

`20261124235900_tidy_users.sql`:

```sql
-- blocks writes: users
alter table users drop column bio;
alter table users add constraint users_plan_check check (plan in ('free', 'pro'));
```

Try it on production:

```terminal
$ reylo migrate deploy --dry-run --url $PROD_URL
✓ This database matches its migrations
✓ The migrations match reylo/schema.sql
✓ Tested 1 pending migration:
    · 20261124235900_tidy_users.sql
      ! checks every row of users while it blocks reads and writes to it
      ! drops users.bio, which holds a value in 1403 rows on this database
      ✗ fails on this database: 8 rows break users_plan_check
        List the rows:
          select * from users where not (plan = ANY (ARRAY['free'::text, 'pro'::text]));

✗ The deploy would fail on rows in this database
  Fix the rows, or the migration if no database has run it, then try again:
    reylo migrate deploy --dry-run
```

A migration that changes data can reach the rows a later constraint checks:

`20261126062650_retire_team_plan.sql`:

```sql
update users set plan = 'pro' where plan = 'team';
```

The dry run can't check that constraint, and says so:

```terminal
$ reylo migrate deploy --dry-run --url $PROD_URL
✓ This database matches its migrations
✓ The migrations match reylo/schema.sql
✓ Tested 3 pending migrations:
    · 20261126062650_retire_team_plan.sql
      ! writes to users, which can't be tried on the 1520 rows it holds on this database
    · 20261126062651_plan_check.sql
    · 20261126062652_plan_check_2.sql
      ! holds rows to users_plan_check, which can't be checked here: 20261126062650_retire_team_plan.sql changes those rows first; 8 rows break it as they stand
        List the rows:
          select * from users where not (plan = ANY (ARRAY['free'::text, 'pro'::text]));
```

The shadow database holds no rows, so a dry run can't try a type conversion or a data write. Where the target holds rows, it warns instead:

`20261202120000_short_codes.sql`:

```sql
-- blocks writes: products
alter table products alter column code type varchar(5);
```

Run the dry run:

```terminal
$ reylo migrate deploy --dry-run --url $PROD_URL
✓ This database is as its migrations left it
✓ The migrations match reylo/schema.sql
✓ Tried the pending migration on a shadow database:
    · 20261202120000_short_codes.sql
      ! rewrites products, copying every row while it blocks reads and writes to it
      ! converts products.code from character varying(10) to character varying(5), which can't be tried here: 1403 rows hold a value in it on this database, and a value the new type can't hold fails the deploy
```

To type your build against the schema the deploy leaves, put the build command after `--`. It runs on the dry run's shadow database, which is dropped when it exits:

```sh
reylo migrate deploy --dry-run -- next build
```

A failed migration rolls back and records nothing. Fix the file, run `reylo migrate dev`, and deploy again. If a database already ran the old version, write a new migration instead. If a lock, a time limit, or a cancel stopped it, clear that first, then deploy again. The time limit may be one the file sets.

A migration can also fail on rows the database already holds. The refusal gives a query that lists them, to fix before you deploy again:

```terminal
$ reylo migrate deploy
Applying to postgres://db.example.com/app
  ✓ 20261123211603_drop_team_plan.sql    applied · 44 ms
  ✗ 20261123211604_drop_team_plan_2.sql  failed

✗ The migration 20261123211604_drop_team_plan_2.sql failed on rows that break users_plan_check
  check constraint "users_plan_check" of relation "users" is violated by some row
  The migration before it, 20261123211603_drop_team_plan.sql, added users_plan_check without checking the rows already in users.
  Nothing was recorded, so the next deploy runs it again.
  List the rows that break it:
    select * from users where not (plan = ANY (ARRAY['free'::text, 'pro'::text]));
  Fix them here, then deploy again:
    reylo migrate deploy
  If the rows are right and only development ran 20261123211604_drop_team_plan_2.sql, change users_plan_check in reylo/schema.sql and delete it, then take it off development and write the replacement:
    reylo migrate dev
    reylo migrate new <name>
    reylo migrate dev
```

A deploy cut off between migrations resumes once it confirms the schema hasn't changed. If that check fails or can't run, run `reylo migrate history push` to store the fingerprint again. That command needs a shadow database.

Migrations and app builds go live at different times, so an old build fails on a renamed or dropped column. Rename in two steps. To rename `users.email` to `contact`, first add `contact`, copy the values, and deploy code that reads `contact` and writes both:

`20261110120000_add_contact.sql`:

```sql
alter table users add column contact text;
update users set contact = email;
```

Once that code runs everywhere, copy what the old build wrote meanwhile. Then drop the old column:

`20261112120000_drop_email.sql`:

```sql
update users set contact = email where contact is null or contact <> email;
alter table users drop column email;
```

Two things the fingerprint leaves out:

- **Comments.** Adding one in a dashboard doesn't stop a deploy.
- **Upgrades.** After you upgrade Reylo or your database's major version, the next deploy stores a new fingerprint and says so.

### `status`

Lists what your database ran and what's pending, and checks the files. It changes nothing and needs no shadow database:

```terminal
$ reylo migrate status --url $PROD_URL
Migrations on postgres://db.example.com/app
  ✓ init.sql                    applied 2026-11-04 12:00 UTC
  ✓ 20261104140347_add_bio.sql  applied 2026-11-04 15:12 UTC
  · 20261105090000_tags.sql     pending
✓ Unchanged since its last migration
✓ The migration files match reylo/reylo.lock
✓ The migrations match reylo/schema.sql
» This database hasn't run 20261105090000_tags.sql
  To run it in development:
    reylo migrate dev
  To run it in production:
    reylo migrate deploy
```

It exits 1 for anything out of step, such as a pending migration or a change made by hand:

```terminal
$ reylo migrate status
Migrations on postgres://localhost:5432/app
  ✓ init.sql                    applied 2026-11-04 12:00 UTC
  ✓ 20261104140347_add_bio.sql  applied 2026-11-04 15:12 UTC
✓ Unchanged since its last migration
✓ The migration files match reylo/reylo.lock

✗ The schema changed since the lock was written
  The lock holds a checksum of reylo/schema.sql from when the migrations last matched it.
  If the schema changed, write and run a migration:
    reylo migrate new <name>
    reylo migrate dev
  If only formatting or comments changed, update the lock:
    reylo migrate dev
```

In CI, run it after a deploy. Before one, run `reylo migrate deploy --dry-run`.

### `lock`

Writes the lock from your database's history. Use it to [turn the lock back on](https://reylo.dev/docs/migrate/usage#lock-free-mode) or replace a lost one. It refuses if a lock exists:

```terminal
$ reylo migrate lock
✓ Wrote reylo/reylo.lock: 2 migrations, in the order this database ran them
✓ The migrations match reylo/schema.sql
```

### `release`

Frees an [Aurora DSQL](https://reylo.dev/docs/aurora-dsql#migrations) or [Turso Cloud](https://reylo.dev/docs/turso#migrations) database that an interrupted run still holds. First make sure nothing else is running:

```terminal
$ reylo migrate release
✓ Released this database from the run started at 2026-12-07 10:42:13 UTC on ci-runner-7 (process 4121)
```

If no run holds the database, it prints `✓ No run is using this database` and changes nothing. It works on any `libsql://` server too. On other databases it changes nothing. Their hold ends with the run.

### `history push`

Records your migrations as run on a database that already has their schema. It runs nothing:

```terminal
$ reylo migrate history push --url $PROD_URL
Recording on postgres://db.example.com/app
  + 20261104160000_users_email.sql  recorded: already in place
✓ Recorded 1 migration without running it
```

If a database skipped a migration, as one kept by another tool can, the rest are recorded. The skipped one moves after them in the lock, for `deploy` to run:

```terminal
$ reylo migrate history push --url $PROD_URL
Recording on postgres://db.example.com/app
  + 20261104160000_users_email.sql  recorded: already in place
✓ Recorded 1 migration without running it
✓ Wrote reylo/reylo.lock: 20261104160000_users_email.sql now runs before 20261103090000_revoke_public.sql, as it did here
» Development databases ran 20261103090000_revoke_public.sql first
  To record the new order on one without running them:
    reylo migrate history push
» This database hasn't run 20261103090000_revoke_public.sql
  To run it:
    reylo migrate deploy
```

It won't move a skipped migration past one that changes data. Instead, it says to make the skipped migration's change and record them all.

### `history pull`

Writes your migration files from your database's history. A deleted migration comes back, and an edited one is overwritten:

```terminal
$ reylo migrate history pull --url $PROD_URL
Pulling from postgres://db.example.com/app
  ↓ 20261104140347_add_bio.sql  written over: it differed from what ran
Not run on this database, and left as they are: 20261105090000_tags.sql
```

A database changed by hand is refused.

## `reylo db`

The commands that work on a development database directly:

```terminal
Usage: reylo db <command> [flags]

Commands:
  push                     Sync this database with schema.sql (may drop data)
    --drop <names>         Allow dropping these tables, columns or partitions
    --rename <old>=<new>   Mark a table or column as renamed
    --force                Allow every drop
    -a, --allow            Allow new schema lint findings for this push
                           (or every save under --watch)
    --watch                Push again on each save
  reset                    Rebuild this database from the migrations
  wipe                     Delete every row, keeping the schema
  protect                  Refuse dev commands and unstated drops here
  unprotect                Allow dev commands and unstated drops again
  introspect               Print this database's schema as SQL
    --schema <name>        A schema to read; repeat for more (Postgres; all by
                           default)

Flags:
  --url <url>              Use this database instead of direct_url
  --json                   Print the result as one JSON object
  -h, --help               Print this help

Exit codes:
  0  It worked
  1  The command was refused or failed
  2  Can't reach the database, or can't read the command
```

### `push`

Syncs your development database with `schema.sql`, without writing a migration. Use it to try a change:

`reylo/schema.sql`:

```sql
create table users (
  id integer primary key,
  email text not null,
  bio text -- [!code --]
  bio text, -- [!code ++]
  nick text -- [!code ++]
);
```

Push it:

```terminal
$ reylo db push
Pushing reylo/schema.sql to postgres://localhost:5432/app
  + alter table users add column nick text;
✓ This database matches reylo/schema.sql
```

As with `reylo migrate new`, a drop or a type change that loses values is refused until you name it:

`reylo/schema.sql`:

```sql
create table users (
  id integer primary key,
  email text not null,
  bio text, -- [!code --]
  nick text -- [!code --]
  bio text -- [!code ++]
);
```

The push is refused:

```terminal
$ reylo db push
✗ This push drops the column users.nick and its data
  To drop it:
    reylo db push --drop users.nick
  Accept all destructive changes:
    reylo db push --force

Nothing was changed.
```

Name a rename with `--rename`, or accept every drop with `--force`:

```terminal
$ reylo db push --rename users.bio=about
$ reylo db push --force
```

With `--watch`, it pushes again each time you save:

```terminal
$ reylo db push --watch
```

It refuses until `reylo migrate dev` has run. Until you write the migration, `reylo migrate dev` says so:

```terminal
$ reylo migrate dev
✓ Up to date with the migrations
» The schema is ahead of the migrations
  To write the changes to a migration file:
    reylo migrate new <name>
```

Once you write it, `reylo migrate dev` records it without running it again. An empty `schema.sql` is refused. To start over, use `reylo db reset`.

### `reset`

Rebuilds your development database from your migrations.

It checks your files first. Then it drops everything, empties the history, and runs every migration. A platform's own objects, such as Supabase's `auth.users`, stay:

```terminal
$ reylo db reset
Resetting postgres://localhost:5432/app
  ! Dropped users (2 rows) and cleared the migration history
  ✓ init.sql                    applied · 5 ms
  ✓ 20261104140347_add_bio.sql  applied · 4 ms
✓ Rebuilt from 2 migrations
```

Objects under [`migrate.exclude`](https://reylo.dev/docs/configuration#migrateexclude) stay too. A reset can't rerun a plain `create` for one of them. Take the object off the list first, or drop it yourself. Either way, you lose its rows.

### `wipe`

Deletes every row, keeping the schema and the history.

It leaves a platform's own tables alone, such as Supabase's `auth.users`:

```terminal
$ reylo db wipe
✓ Deleted every row of 2 tables on postgres://localhost:5432/app
» The schema and migration history stay
```

### `protect`

Guards a database against development commands and accidental drops. Run it once, on production:

```terminal
$ reylo db protect --url $PROD_URL
✓ Protected postgres://db.example.com/app
» Development commands refuse this database, and a deploy refuses a drop its migration doesn't state
```

The `migrate dev`, `db push`, `db reset`, and `db wipe` commands then refuse it, whatever flags you pass:

```terminal
$ reylo db reset
✗ This database is protected, and reylo db reset is for development databases

Nothing was changed.
```

A deploy still runs your migrations. One that drops a table or column has to say so in its file:

```terminal
$ reylo migrate deploy
Applying to postgres://db.example.com/app
  ✗ 20261104150000_drop_bio.sql  not applied

✗ Migration 20261104150000_drop_bio.sql drops the column users.bio, and this database is protected
  If it's meant to, say so at the top of the file, then deploy again:
    -- loses data: users.bio
    reylo migrate deploy
```

Running `reylo migrate new` with `--drop` writes that line for you. A dry run refuses the same migrations.

The mark is a table named `__protected`, so any tool can check for it:

```sql
-- what reylo db protect runs
create table __protected (note text not null primary key);

-- optional: shown with each refusal
insert into __protected values ('Production, ask the platform team');
```

Before you protect a database, know what comes with it:

- **Upgrade Reylo wherever you deploy from.** An older version reads the table as a change made by hand, and refuses to deploy.
- **Copies are protected too.** A Neon branch or a restored backup has the same table. [Unprotect it](https://reylo.dev/docs/migrate/cli#unprotect) to use the copy for development.
- **Changed rows aren't covered.** A migration's own `delete`, `truncate`, or type change still runs, and so does dropping a MySQL partition. Neither is anything you send with `reylo sql`.
- **Indirect drops depend on the database.** On MySQL and Aurora DSQL, Reylo catches only the drops a migration spells out. Elsewhere it also catches one made by a cascade or a dynamic statement.

### `unprotect`

Takes the protection off. Use it on a copy you want to develop on, such as a Neon branch:

```terminal
$ reylo db unprotect --url $BRANCH_URL
✓ Unprotected postgres://branch.example.com/app
» Development commands can change this database, and a deploy runs any drop
» Its note was: Production, ask the platform team
```

This drops every table named `__protected`, in any schema, along with its notes.

### `introspect`

Prints your database's schema as SQL. It checks on a shadow database that the SQL makes exactly what you have:

```terminal
$ reylo db introspect
create table users (
  id integer not null,
  email text not null,
  constraint users_pkey primary key (id)
);
```

In a terminal, the SQL is colored. Piped or redirected output is plain SQL.

If it can't check the schema, it prints the database's own dump instead, and says why on stderr. That happens when:

- Reylo's SQL can't make all of your schema
- your role can't create a database, and `shadow_url` is unset
- `--schema` names only some of your schemas

On Postgres, the dump needs `pg_dump` of your server's version or newer. When it does check the schema, a `shadow_url` whose server can't make a shadow database fails the run.

To save it over `schema.sql`, write a temporary file first so a failed run can't empty it:

```terminal
$ reylo db introspect > schema.new.sql && mv schema.new.sql reylo/schema.sql
```

## Exit codes

A script can tell a waiting migration from a database that's down:

| Exit code | Meaning |
| --- | --- |
| `0` | It worked, and nothing is out of step |
| `1` | A migration is pending, was refused, or failed |
| `2` | Reylo couldn't reach the database, or the command has a mistake in it |

Any of these is a `2`:

- Nothing listens at the address, or the host doesn't resolve
- The server doesn't answer in time, or refuses the login
- The connection is lost before the command finishes
- The SQLite file is missing

After a `2`, a script can try again. This job waits for a database that's still starting:

```sh
for try in 1 2 3 4 5; do
  reylo migrate deploy && exit 0
  [ $? -eq 2 ] || exit 1 # refused or failed: a retry won't help
  sleep 5
done
exit 2
```

If `deploy` loses its connection, some migrations may have run. The next deploy reads your database's history:

- **On Postgres, SQLite, and SQL Server,** it runs the rest.
- **On MySQL,** it runs the rest too, unless one was cut off partway. Then it exits `1` until you [settle it](https://reylo.dev/docs/migrate/mysql#interrupted-deploys-and-executable-comments).
- **On Aurora DSQL and Turso Cloud,** it may exit `1` because the lost run still holds the database. Once no other deploy is running, free it with [`reylo migrate release`](https://reylo.dev/docs/migrate/cli#release).

With `--json`, the code is also in `exit`. With `deploy --dry-run -- <command>`, the code is your command's once it runs.

## Configuration

Every setting is optional. These are the defaults:

`.reylo.yaml`:

```yaml
# the directory of schema.sql, the migrations, the lock and the cache
dir: reylo

# the database to migrate
direct_url: ${DATABASE_URL}

# a server for shadow databases; null uses your database's own
shadow_url: null
```

To migrate another database, pass `--url`. On [Turso Cloud](https://reylo.dev/docs/turso#migrations), that's its `libsql://` URL with your auth token:

```terminal
$ reylo migrate status --url $PROD_URL
```

Most commands use shadow databases. These are throwaway databases where Reylo Migrate replays your migrations to read the schema they make. A deploy needs none:

| Uses a shadow database | Uses none |
| --- | --- |
| `reylo migrate init` | `reylo migrate deploy` |
| `reylo migrate new` | `reylo migrate status` |
| `reylo migrate dev` | `reylo db wipe` |
| `reylo migrate deploy --dry-run` | |
| `reylo migrate lock` | |
| `reylo migrate history push` | |
| `reylo migrate history pull` | |
| `reylo db push` | |
| `reylo db reset` | |
| `reylo db introspect` | |

How shadow databases are created depends on your database:

**Postgres**

- **Creation:** Reylo makes shadows on your server with `create database`, so your role needs `CREATEDB`. Local superusers have it, as do Neon's and Supabase's roles.
- **Caching:** Reylo keeps up to 32 shadows, so runs replay only new migrations.
- **Template and grants:** Each shadow copies `template0`, with your target's encoding, locale, extensions, settings, and grants. Objects you added to `template1` aren't copied. If a command flags them, list them under [`migrate.exclude`](https://reylo.dev/docs/configuration#migrateexclude).
- **Another server:** Point `shadow_url` at one if an untrusted extension needs a superuser, or if your host refuses `create database`. For Timescale Cloud, use a `timescale/timescaledb-ha` server.
- **Azure and Aurora DSQL:** On Azure, add each extension to `azure.extensions`. On [Aurora DSQL](https://reylo.dev/docs/aurora-dsql#shadow-clusters), each shadow is a temporary cluster in your region.
- **Platform objects:** Some belong to a superuser your role can't act as, like Timescale Cloud's `timescale_functions`. Reylo compares with a fresh database, and reports only the schemas, extensions, or routines a shadow database lacks. If a `reylo_platform` role can recreate them, the notice prints the `reylo sql` command and the role that can run it.
- **The `reylo_platform` role:** Reylo never creates roles. Create this one once on the shadow server, and grant it to the role that creates shadow databases.
- **No command** is printed for an extension only a superuser can create, or for objects in, or `USAGE` on, a schema every new database already has. For those, point `shadow_url` at a server where a superuser can provide them.
- **Supabase:** Shadows include the platform's schemas, so migrations can reference `auth.users`. They also have defaults like `supabase_realtime`.
- **`pg_cron`:** To create it, Reylo briefly names the shadow `contrib_regression`. That needs a direct connection, with no pooler.

**MySQL**

- **Creation:** Reylo makes shadows on your server with `create database`, so your user needs the global `CREATE` privilege. PlanetScale refuses `create database`. Point `shadow_url` at a plain MySQL 8.4 server there.
- **Cross-database statements:** Reylo parses each statement as the server reads it. It refuses a write to another database. It also refuses a statement it can't parse that names one, unless it's a read. To allow them, point `shadow_url` at a separate server. Or start from a new baseline with `reylo migrate init` and `reylo migrate history push --url <db>`.

**SQLite**

Shadows run in memory and need no privileges. On [Turso Cloud](https://reylo.dev/docs/turso#migrations), or with libSQL-only SQL, they run on libSQL's engine. If a local file uses SQL from Turso's own engine, such as a `using fts` index, they're temporary files on the Turso version your project uses.

**SQL Server**

Reylo makes shadows on your server with `create database`. Your login needs the `CREATE ANY DATABASE` permission from the `dbcreator` role.

Some statements reach past a shadow database. Every command refuses a migration that has one, `deploy` and `status` included. A `schema.sql` that has one is refused by `status`, and by every command that loads it into a shadow. These are statements that:

- change a role, a database, a tablespace, or a server setting
- on MySQL, name a database, as in `app.users`

Create roles in your server's setup, outside the migrations. Reylo doesn't look inside `do` blocks. Every shadow runs them on your database's server, unless `shadow_url` names another.

If your role can't create a database, point `shadow_url` at a server of the same version where it can:

`.reylo.yaml`:

```yaml
# a local Postgres 18, for a hosted Postgres 18
shadow_url: postgres://localhost:5433/postgres
```

Every setting, for migrations and the rest of Reylo, is in the [`.reylo.yaml` reference](https://reylo.dev/docs/configuration).
