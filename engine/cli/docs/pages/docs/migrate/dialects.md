# Dialects

> Databases supported by Reylo Migrate, with dedicated guides for Postgres, MySQL, and SQLite.

[Reylo Migrate](https://reylo.dev/docs/migrate) diffs your `schema.sql` and runs migrations on Postgres, MySQL, and SQLite.

| Database | Versions | Shadow databases | Programmatic `migrate(client)` |
| --- | --- | --- | --- |
| **[Postgres](https://reylo.dev/docs/migrate/postgres)** | 14 to 19 | `CREATE DATABASE` (cached up to 32) or `shadow_url` | `pg`, postgres.js 4+ |
| **[MySQL](https://reylo.dev/docs/migrate/mysql)** | 8.0.38 and 8.4+ | `CREATE DATABASE` or `shadow_url` | `mysql2` |
| **[SQLite](https://reylo.dev/docs/migrate/sqlite)** | Bundled 3.54, libSQL, Turso engine | In memory | `better-sqlite3`, `node:sqlite`, `bun:sqlite`, `@tursodatabase/database`, Durable Objects |

## Postgres

Diff Postgres objects in `schema.sql` and run non-blocking migrations in production ([Postgres guide](https://reylo.dev/docs/migrate/postgres)):

- **Non-blocking DDL:** Builds indexes with `concurrently`. Splits a new constraint into `not valid`, then `validate`.
- **Full object coverage:** Custom types, materialized views, partitions, triggers, RLS policies, and grants.
- **Safe deploys:** Refreshes planner statistics on retyped columns. An advisory lock makes deploys take turns.

## MySQL

Catch table copies that block writes before you deploy them ([MySQL guide](https://reylo.dev/docs/migrate/mysql)):

- **Copy and lock guards:** Tries `LOCK=NONE` and `LOCK=SHARED` on a shadow database. A table copy that blocks writes needs `--blocking`.
- **Full object coverage:** Table options, `CHECK` constraints, generated columns, triggers, routines, and scheduled events.
- **Safe deploys:** Runs `ALTER TABLE` in strict mode. Swaps triggers under `LOCK TABLES`.

## SQLite

Rebuild tables safely with foreign keys on, and test changes in memory ([SQLite guide](https://reylo.dev/docs/migrate/sqlite)):

- **Safe table rebuilds:** Rebuilds a table together with the tables that reference it. Rows, `rowid`, and dependent objects stay intact.
- **SQLite-native DDL:** Tracks `STRICT` and `WITHOUT ROWID` tables, generated columns, partial indexes, and FTS5 virtual tables.
- **In-process and edge deploys:** Locks with `BEGIN IMMEDIATE`. Runs inside your app, on local files, Turso, and Durable Objects.
