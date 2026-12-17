# Dialects

> Databases supported by Reylo, with per-dialect references for types, nullability, drivers, and edge cases on Postgres, MySQL, SQLite, ClickHouse, and SQL Server.

Reylo infers query types directly from your live database across five SQL dialects. Pick a database below for supported versions and dialect rules:

  - **[Postgres](https://reylo.dev/docs/postgres)**: Postgres 14 to 19, enums, domains, ranges, JSON Schema, pgvector, and 10+ drivers.
  - **[MySQL](https://reylo.dev/docs/mysql)**: MySQL 8.0 and 8.4+, MariaDB, strict SQL modes, JSON constructors, and mysql2 or PlanetScale.
  - **[SQLite](https://reylo.dev/docs/sqlite)**: Bundled SQLite 3.54, STRICT tables, expression nullability, D1, Turso, and Durable Objects.
  - **[ClickHouse](https://reylo.dev/docs/clickhouse)** (preview): Declared parameter types, arrays, tuples, maps, LowCardinality, and HTTP client setup.
  - **[SQL Server](https://reylo.dev/docs/sqlserver)** (preview): T-SQL parameter types, FOR JSON, Entra ID authentication, and mssql or tedious drivers.

## Overview

Each dialect's supported server versions and connection scheme:

| Database | Versions | URL scheme | Migrations |
| --- | --- | --- | --- |
| **[Postgres](https://reylo.dev/docs/postgres)** | 14 to 19 | `postgres://`, `postgresql://` | [Postgres migrations](https://reylo.dev/docs/migrate/postgres) |
| **[MySQL](https://reylo.dev/docs/mysql)** | 8.0.38 and 8.4+ | `mysql://`, `mariadb://` | [MySQL migrations](https://reylo.dev/docs/migrate/mysql) |
| **[SQLite](https://reylo.dev/docs/sqlite)** | Bundled 3.54, libSQL, Turso | `sqlite:` | [SQLite migrations](https://reylo.dev/docs/migrate/sqlite) |
| **[ClickHouse](https://reylo.dev/docs/clickhouse)** | Preview | `clickhouse+http://`, `clickhouse+https://` | Queries only |
| **[SQL Server](https://reylo.dev/docs/sqlserver)** | Preview | `sqlserver://`, `mssql://` | Preview |
