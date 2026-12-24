# CLI

> The reylo migrate and reylo db commands, each with its flags, what it prints and what it refuses.

Reylo Migrate is two groups of commands, one for migrations and one for a development database.

Some commands only run in development:

> **Development only.** Four commands refuse to run where `CI` is set to anything but `false`, `0` or an empty value: `migrate dev`, `db push`, `db reset` and `db wipe`.

## `reylo migrate`

The commands that write, check and run migrations:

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

It reads every schema. Where its own SQL can't reproduce your schema exactly, it falls back to the database's dump. On Postgres, that needs `pg_dump` matching your server's version or newer.

It leaves out the history tables of other migration tools, as it leaves out its own:

| Tool | Table |
| --- | --- |
| Prisma Migrate | `_prisma_migrations` |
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

Any other tool's objects go under [`migrate.exclude`](https://reylo.dev/docs/configuration#migrateexclude).

On Supabase, it leaves out what every new Supabase database has, such as the `supabase_realtime` publication. It writes your changes to it, and each table's own grants:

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

The file is plain SQL you can edit freely to add data changes:

`reylo/migrations/20261104140347_add_bio.sql`:

```sql
alter table users add column bio text;
```

How `new` plans and guards your files:

- **Shadow diff:** Replays your migrations on a shadow database and writes the diff to `schema.sql`. Without `schema.sql`, it diffs your development database in [schemaless mode](https://reylo.dev/docs/migrate/usage#schemaless-mode).
- **Dev sync check:** Refuses to run if your development database ran an edited or deleted migration, such as one from another branch. Settle that with `reylo migrate dev` first.
- **First migration:** Creates an empty `reylo.lock` for `reylo migrate dev` to fill.

Pass a flag to confirm [drops](https://reylo.dev/docs/migrate/usage#drops), [renames](https://reylo.dev/docs/migrate/usage#column-renames), or [blocking rewrites](https://reylo.dev/docs/migrate/usage#table-rewrites):

| Flag | Allows |
| --- | --- |
| `--drop <names>` | Dropping named tables, columns, or partitions, or a lossy type change |
| `--rename <old>=<new>` | Marking a table or column as renamed so rows are kept |
| `--blocking` | Statements that block writes while scanning or copying every row |
| `-a`, `--allow` | Allowing new schema lint findings for this change only |
| `--no-strict-checks` | Skipping the Postgres row pre-check before split `CHECK` and `SET NOT NULL` constraints |

Confirm each change on the command line:

```terminal
$ reylo migrate new drop_bio --drop users.bio
$ reylo migrate new rename_title --rename posts.title=heading
$ reylo migrate new widen_amount --blocking
```

Both `migrate new` and `db push` refuse new structural findings and warn on two Postgres types. Pass `--allow` (or `-a`) to allow all new schema lint findings and silence warnings for one change:

```sh
reylo migrate new events --allow
reylo db push --allow
```

When `--allow` accepts findings, `reylo migrate new` writes one named header line per triggered rule for `deploy --dry-run`:

`reylo/migrations/20261220120000_events.sql`:

```sql
-- allow: missing-primary-key
create table events (payload text not null);
```

Hand-written migrations accept the same `-- allow: <rule>` header, one line per rule. The five structural rules refuse new findings, while the two Postgres type rules warn without failing:

- **`missing-primary-key`:** Table with no primary key (all migration databases).
- **`duplicate-index`:** Redundant non-unique index (all migration databases). SQLite and libSQL compare ordinary indexes and matching stored expression or partial index definitions, not all equivalent SQL. MySQL compares visible `BTREE` indexes with named columns.
- **`int-key`:** Auto-numbered column narrower than `bigint` (all except SQLite and Turso).
- **`unindexed-foreign-key`:** Foreign key with no matching index (all except MySQL). Named key columns must lead the index in any order, not arbitrary expressions. SQLite and libSQL check the parent collation. Postgres checks the lookup's comparison operator, its collation, and that the indexed type needs no conversion. A plain `bigint` index can't serve a `numeric` parent. On Postgres, indexes on every referencing partition suffice. It skips `NOT ENFORCED` keys, still checks `NOT VALID` keys, and accounts for disabled parent action triggers in dry runs. Postgres and SQL Server accept a single key-column `IS NOT NULL` filter, not arbitrary predicates.
- **`missing-referenced-table`:** Foreign key to a table `schema.sql` doesn't have (SQLite and Turso only). With foreign keys on, dropping a table can delete the rows that still reference it, and later inserts fail with `no such table`. Tables under `migrate.exclude` don't count.
- **`timestamp-without-time-zone`:** Postgres `timestamp` column without a time zone (Postgres warning).
- **`json-not-jsonb`:** Postgres `json` column instead of `jsonb` (Postgres warning).

How schema checks behave across commands:

- **Dry runs:** Calling `reylo migrate deploy --dry-run` checks pending migrations together and attributes surviving findings to their introducing file across renames. Structural findings fail the dry run, type rules warn, and `deploy` has no lint bypass flag.
- **Watch mode:** Passing `--allow` to `reylo db push --watch` allows new findings on every save until the command stops.
- **Scope and unchanged commands:** Real `deploy` and `migrate dev` skip these checks, and pre-existing findings are ignored. Passing `--allow` never authorizes drops or blocking writes, and `--force` still accepts only drops.
- **Project-wide setting:** List rule names or set `all` under [`migrate.allow`](https://reylo.dev/docs/configuration#migrateallow) in `.reylo.yaml` to silence rules across every migration.

**Postgres**

New indexes and constraints never block writes while scanning rows:

- **Concurrent indexes:** New indexes build with `concurrently`. Changed indexes build beside the old one before [swapping in](https://reylo.dev/docs/migrate/postgres#concurrent-indexes).
- **Split constraints:** New `CHECK`, `FOREIGN KEY`, and `SET NOT NULL` constraints split into two migrations: `NOT VALID` first, then `VALIDATE`.
- **Strict checks:** Split `CHECK` and `SET NOT NULL` migrations prepend a non-blocking row pre-check by default. Pass `--no-strict-checks` or set [`migrate.strict_checks: false`](https://reylo.dev/docs/configuration#migratestrict_checks) to skip it, and pass `--strict-checks` to re-enable it.
- **Blocking changes:** Table rewrites, exclusion constraints, and deferrable keys require `--blocking`. Adding an identity to an unindexed column does too.
- **Lock retries and enums:** Statements release a busy lock after half a second and retry from the start. A new enum value used in the same change gets its own file first. Postgres can't use an enum value in the transaction that adds it.

**MySQL**

MySQL probes table copies on a shadow database before writing the file:

- **Blocking copies:** Changes that copy a table while blocking writes require `--blocking`. That includes most type changes, removed enum values, and [re-partitioned tables](https://reylo.dev/docs/migrate/mysql#locks-table-copies-and-ddl-commits).
- **Triggers:** Modified triggers drop and recreate in one migration under `lock tables`, so no write runs without the trigger.
- **Partitions:** Adding a partition at the end of a range or list table runs in place without copying rows. Removing a partition drops its rows and requires `--drop`, such as `--drop measurements.p2026`.

**SQLite**

SQLite handles unsupported `ALTER TABLE` edits with automatic rebuilds:

- **Table rebuilds:** Unsupported table changes generate a foreign-key-safe [table rebuild](https://reylo.dev/docs/migrate/sqlite#table-rebuilds). Rows, `rowid`, and dependent objects stay intact.
- **Single-transaction deploys:** Migrations run inside a `BEGIN IMMEDIATE` write transaction, so `--blocking` isn't needed.

**SQL Server**

SQL Server support is in preview. Generated migrations run schema edits and `GO`-separated batches inside a single transaction alongside the history row.

### `dev`

Applies pending migrations to your development database, rewinding if needed, and writes the lock. A rewind may drop data:

```terminal
$ reylo migrate dev
Applying to postgres://localhost:5432/app
  ↺ 20261104120000_tags.sql   rewound: it isn't in the migrations
    ! Dropped tags (3 rows)
  ✓ 20261104130000_posts.sql  applied · 3 ms
✓ Wrote reylo/reylo.lock
```

Each time, it takes these steps:

1. **Compare** (your database): Reads what your database ran, and keeps it as far as it agrees with your migrations, in the lock's order.
2. **Replay** (a shadow database): Runs the migrations it kept on a shadow database, to read the schema they make.
3. **Rewind** (your database): Undoes what your database ran past that point, by the change from what it has to that schema.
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
    reylo run 'alter table users drop column hotfix;'
  To rebuild this database from the migrations, losing its rows:
    reylo db reset

Nothing was changed.
```

When nothing changed since its last run, it skips the shadow databases.

### `deploy`

Runs the lock's pending migrations in order, each in one transaction with its history row and with no shadow database:

```terminal
$ reylo migrate deploy
Applying to postgres://db.example.com/app
  ✓ 20261104140347_add_bio.sql  applied · 12 ms
✓ Applied 1 migration
```

**Postgres**

- **Session reset:** Session settings reset between files, except custom settings such as `myapp.tenant`.
- **Planner statistics:** Runs `analyze <table> (<columns>)` after any migration that changes a column's type. Type changes drop column statistics, and `analyze` refreshes them without blocking reads or writes.

**MySQL**

- **Session reset and strict mode:** Session and user variables reset between files. Table changes run in strict mode regardless of `sql_mode`, failing on values that don't fit the new type. New `AUTO_INCREMENT` columns keep existing `0`s and fail on `NULL`.
- **Implicit commits and comments:** Because MySQL commits DDL implicitly, each migration holds one schema change. Executable comments (`/*!50001 … */`) run as written and are checked both with and without their text.
- **Interrupted runs:** A deploy cut off mid-migration never re-runs it automatically. If an invisible change like `truncate` didn't run, run it with `reylo run --file`, then settle history with `reylo migrate history push`.

**SQLite**

Each migration runs with its history row inside a `BEGIN IMMEDIATE` write transaction. The same deploy engine also runs in-process via WebAssembly ([programmatic API](https://reylo.dev/docs/migrate/sqlite#programmatic-api)).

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

To deploy into a database shared with another app, pass `--no-drift-check` to skip schema-drift checks. Edited, missing, or reordered migrations are still refused:

```terminal
$ reylo migrate deploy --no-drift-check
Applying to postgres://db.example.com/app
  ✓ 20261104140347_add_bio.sql  applied · 12 ms
✓ Applied 1 migration
```

With `--dry-run`, pending migrations still run on a shadow without comparing the database. Both apps need distinct object names, since the shadow never holds the other app's objects. Your schema must stand alone, and a database holding another Reylo project's history is refused. On MySQL, `--no-drift-check` refuses a multi-statement `init.sql` because DDL commits per statement. Write the starting schema as one-statement migrations; to replace an `init.sql` that databases already ran, lock the new files with `reylo migrate dev --url <empty-db>`, then run `reylo migrate history push --url <db>` on each of those databases. To settle an interrupted MySQL deploy, follow the recovery steps the refusal prints. Since `history push` compares the whole database, list the other app's objects under `migrate.exclude` before running it on a shared MySQL database.

If the database ran every migration in your files plus newer ones after them, `deploy` warns and runs nothing:

```terminal
$ reylo migrate deploy
! This database ran a migration these files don't have (20261201110000_add_bio.sql), so nothing will run
```

A split history or an edited migration is still refused, and `reylo migrate status` still exits 1.

With `--dry-run`, it runs nothing and tries everything on shadow databases instead. Run it in CI:

```terminal
$ reylo migrate deploy --dry-run
✓ This database matches its migrations
✓ The migrations match reylo/schema.sql
✓ Tested 1 pending migration:
    · 20261104140347_add_bio.sql
```

It reports what each pending migration blocks and drops, written by hand or not. On Postgres and MySQL, blocking writes while reading every row fails without a [`-- blocks writes:`](https://reylo.dev/docs/migrate/usage#table-rewrites) comment:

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

To type your build against the schema the deploy leaves, put it after `--`. It runs on the dry run's shadow database, which is dropped when it exits:

```sh
reylo migrate deploy --dry-run -- next build
```

A failed migration rolls back and records nothing. Fix the file, run `reylo migrate dev`, and deploy again. Where a database already ran the old version, write a new migration instead. If a lock, time limit, or cancel stopped it, resolve what stopped it, including a limit the file sets itself, and deploy again.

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

Migrations and app builds go live at different times, so old builds fail on renamed or dropped columns. Rename in two steps. To rename `users.email` to `contact`, add `contact`, copy values, and deploy code that reads `contact` and writes both:

`20261110120000_add_contact.sql`:

```sql
alter table users add column contact text;
update users set contact = email;
```

Once it runs everywhere, copy what the old build wrote meanwhile, and drop the old column:

`20261112120000_drop_email.sql`:

```sql
update users set contact = email where contact is null or contact <> email;
alter table users drop column email;
```

Two things the fingerprint leaves out:

- **Comments.** One added in a dashboard stops no deploy.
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

Writes the lock from your database's history. Use it to [turn the lock back on](https://reylo.dev/docs/migrate/usage#lock-free-mode) or replace a lost one. It refuses where a lock exists:

```terminal
$ reylo migrate lock
✓ Wrote reylo/reylo.lock: 2 migrations, in the order this database ran them
✓ The migrations match reylo/schema.sql
```

### `release`

Frees an [Aurora DSQL](https://reylo.dev/docs/aurora-dsql#migrations) or [Turso Cloud](https://reylo.dev/docs/turso#migrations) database left held by an interrupted run. Run it only once you're sure nothing else is running:

```terminal
$ reylo migrate release
✓ Released this database from the run started at 2026-12-07 10:42:13 UTC on ci-runner-7 (process 4121)
```

When no run holds the database, it prints `✓ No run is using this database` and changes nothing. It applies to any `libsql://` server too. On other databases it changes nothing, since their hold ends with the run.

### `history push`

Records your migrations as run on a database that already has their schema, running nothing:

```terminal
$ reylo migrate history push --url $PROD_URL
Recording on postgres://db.example.com/app
  + 20261104160000_users_email.sql  recorded: already in place
✓ Recorded 1 migration without running it
```

A database that skipped a migration, as one another tool kept can, has the rest recorded. The skipped one moves after them in the lock, for deploy to run:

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

It moves nothing past a migration that changes data. There, it says to make the skipped migration's change and record them all.

### `history pull`

Writes your migration files from your database's history. A deleted migration comes back, and an edited one is written over:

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
  introspect               Print this database's schema as SQL
    --schema <name>        A schema to read; repeat for more (Postgres; all by
                           default)

Flags:
  --url <url>              Use this database instead of direct_url
  --json                   Print the result as one JSON object
  -h, --help               Print this help
```

### `push`

Synchronizes your development database with `schema.sql`, writing no migration, for trying a change:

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

Once you write it, `reylo migrate dev` records it without running it again. An empty `schema.sql` is refused: to start over, use `reylo db reset`.

### `reset`

Rebuilds your development database from your migrations.

It checks your files first, then drops everything, empties the history and runs every migration. A platform's own objects, such as Supabase's `auth.users`, stay:

```terminal
$ reylo db reset
Resetting postgres://localhost:5432/app
  ! Dropped users (2 rows) and cleared the migration history
  ✓ init.sql                    applied · 5 ms
  ✓ 20261104140347_add_bio.sql  applied · 4 ms
✓ Rebuilt from 2 migrations
```

### `wipe`

Deletes every row, keeping the schema and the history.

It leaves a platform's own tables alone, such as Supabase's `auth.users`:

```terminal
$ reylo db wipe
✓ Deleted every row of 2 tables on postgres://localhost:5432/app
» The schema and migration history stay
```

### `introspect`

Prints your database's schema as SQL, checked on a shadow database to make exactly what your database has:

```terminal
$ reylo db introspect
create table users (
  id integer not null,
  email text not null,
  constraint users_pkey primary key (id)
);
```

In a terminal, a spinner shows while it reads and SQL output is coloured. Piped or redirected output is plain SQL.

Where it can't check the schema, it prints the database's own dump instead, and says why on stderr. That's where:

- Reylo's SQL can't make all of your schema
- your role can't create a database, and `shadow_url` is unset
- `--schema` names only some of your schemas

On Postgres, the dump needs `pg_dump` of your server's version or newer. Where it checks the schema, a `shadow_url` whose server can't make a shadow database fails the run.

To save it over `schema.sql`, write a temporary file first so a failed run can't empty it:

```terminal
$ reylo db introspect > schema.new.sql && mv schema.new.sql reylo/schema.sql
```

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

Most commands use shadow databases: throwaway databases where Reylo Migrate replays your migrations to read the schema they make. A deploy needs none:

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

- **Creation and caching:** Created on your server with `create database`, so your role needs `CREATEDB`. Local superusers, Neon, and Supabase roles have it. Reylo caches up to 32 shadows, so runs replay only new migrations.
- **Template and grants:** Each shadow copies `template0` with your target's encoding, locale, and extensions, along with its settings and grants. Objects added to `template1` by hand aren't copied; list them under [`migrate.exclude`](https://reylo.dev/docs/configuration#migrateexclude) if commands flag them.
- **Hosted servers and extensions:** Point `shadow_url` at another server if a non-trusted extension needs a superuser. Do the same where your host refuses `create database`, such as Timescale Cloud with `timescale/timescaledb-ha`. On Azure, add each extension to `azure.extensions`. On [Aurora DSQL](https://reylo.dev/docs/aurora-dsql#shadow-clusters), each shadow is an ephemeral cluster in your region.
- **Platform objects:** A hosted superuser your role can't act as may own platform objects like Timescale Cloud's `timescale_functions`. Reylo compares against a fresh database and reports only schemas, extensions, or routines a shadow database actually lacks. When a `reylo_platform` role can recreate them, the notice prints the `reylo run` command and which role can run it. Reylo never creates roles; create and grant `reylo_platform` once on the shadow server to the role creating shadow databases. Superuser-only extensions, or objects in, and `USAGE` on, schemas every new database already has, get no command. For those, point `shadow_url` at a server where a superuser can provide them.
- **Supabase and `pg_cron`:** Supabase shadows include platform schemas (so migrations can reference `auth.users`) and defaults like `supabase_realtime`. Creating `pg_cron` briefly names the shadow `contrib_regression`, which needs a direct connection with no pooler.

**MySQL**

- **Creation:** Created on your server with `create database`, so your user needs the global `CREATE` privilege. PlanetScale refuses `create database`, so point `shadow_url` at a plain MySQL 8.4 server.
- **Cross-database statements:** Shadow replays parse statements as the server reads them. Unless `shadow_url` names another server, Reylo refuses writes and unparseable non-read statements targeting another database. Point `shadow_url` at a separate server, or re-baseline with `reylo migrate init` and `reylo migrate history push --url <db>`.

**SQLite**

Shadows run in memory with no privileges required. [Turso Cloud](https://reylo.dev/docs/turso#migrations) and projects using libSQL-only SQL run shadows on libSQL's engine. Local files using Turso's engine SQL (such as a `using fts` index) run shadows through `@tursodatabase/database`.

**SQL Server**

Created on your server with `create database`. Your login needs the `CREATE ANY DATABASE` permission from the `dbcreator` role.

Every command refuses a migration that would reach past its shadow, `deploy` and `status` included. A `schema.sql` that would is refused by `status` and by every command that loads it into a shadow. That's one with a statement that:

- changes a role, a database, a tablespace, or a server setting
- on MySQL, names a database, as in `app.users`

Make roles with your server's setup, outside the migrations. Reylo doesn't inspect `do` blocks, so every shadow runs them on your database's server unless `shadow_url` names another.

Where your role can't create a database, point `shadow_url` at a server that can, running the same version:

`.reylo.yaml`:

```yaml
# a local Postgres 18, for a hosted Postgres 18
shadow_url: postgres://localhost:5433/postgres
```

Every setting, for migrations and the rest of Reylo, is in the [`.reylo.yaml` reference](https://reylo.dev/docs/configuration).
