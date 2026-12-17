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

- **Non-blocking DDL:** Builds indexes with `concurrently` and splits new constraints into `not valid` plus `validate`.
- **Full object coverage:** Tracks custom types, materialized views, and partitions. Diffs triggers, RLS policies, and grants too.
- **Safe deploys:** Refreshes planner statistics on retyped columns and serializes deploys with advisory locks.

## MySQL

Catch write-blocking table copies early and keep implicit-commit DDL safe on deploy ([MySQL guide](https://reylo.dev/docs/migrate/mysql)):

- **Copy and lock guards:** Probes `LOCK=NONE` and `LOCK=SHARED` on a shadow database and requires `--blocking` for table copies.
- **Full object coverage:** Tracks table options, `CHECK` constraints, and generated columns. Diffs triggers, routines, and scheduled events too.
- **Safe deploys:** Runs `ALTER TABLE` in strict mode and swaps triggers under `LOCK TABLES`.

## SQLite

Generate foreign-key-safe table rebuilds and test changes against in-memory shadow databases ([SQLite guide](https://reylo.dev/docs/migrate/sqlite)):

- **Safe table rebuilds:** Rebuilds tables and referencing tables together while keeping rows, `rowid`, and dependent objects intact.
- **SQLite-native DDL:** Tracks `STRICT` and `WITHOUT ROWID` tables alongside generated columns, partial indexes, and FTS5 virtual tables.
- **In-process and edge deploys:** Uses `BEGIN IMMEDIATE` write locking and embeds via WebAssembly for local files, Turso, and Durable Objects.
