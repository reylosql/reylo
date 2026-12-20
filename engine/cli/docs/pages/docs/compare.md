# Comparisons

> How Reylo compares with Prisma, Drizzle, Kysely, TypeORM, sqlc, sqlx, PgTyped, Prisma TypedSQL, SafeQL, TypeSQL, Atlas, Flyway, and Liquibase.

Every mark comes from real runs; hover a mark or row name for details:

  - **[Drizzle](https://reylo.dev/docs/drizzle)**: Live database SQL inference vs Drizzle's TypeScript schema, sharing connections, and migrating.
  - **[Prisma](https://reylo.dev/docs/prisma)**: Zero-codegen SQL files vs Prisma Client, nested JSON fetching, and moving off Prisma Migrate.
  - **[sqlx](https://reylo.dev/docs/sqlx)**: Full SQL inference, cardinality, and JSON shapes on your existing sqlx pool, plus migration steps.

## ORMs and query builders

ORMs and query builders derive their types from a schema kept in your code:

| | Reylo | [Prisma](https://www.prisma.io/orm) | [Drizzle](https://orm.drizzle.team) | [Kysely](https://kysely.dev) | [TypeORM](https://typeorm.io) |
| --- | --- | --- | --- | --- | --- |
| Live database | yes | no | no | no | no |
| Nullable left joins | yes | no | partly | partly | no |
| Nullable expressions | yes | partly | partly | partly | partly |
| Aggregates | yes | partly | partly | partly | no |
| Window functions | yes | no | no | no | no |
| Subqueries | yes | partly | partly | partly | partly |
| WITH queries | yes | no | partly | partly | no |
| Set operations | yes | no | partly | partly | no |
| Returning rows | yes | partly | partly | partly | partly |
| Enums | yes | partly | partly | partly | partly |
| Parameter types | yes | yes | yes | yes | yes |
| Nullable parameters | yes | yes | yes | partly | yes |
| Cardinality | yes | no | no | no | no |
| Nested JSON | yes | partly | partly | partly | partly |
| JSON Schema types | yes | no | no | no | no |

## SQL tools

SQL-first tools infer types from `.sql` files or tagged templates using codegen, compiler plugins, or macros:

| | Reylo | [sqlc](https://sqlc.dev) | [PgTyped](https://pgtyped.dev) | [sqlx](https://github.com/transact-rs/sqlx) | [TypedSQL](https://www.prisma.io/docs/orm/prisma-client/using-raw-sql/typedsql) | [SafeQL](https://safeql.dev) | [TypeSQL](https://github.com/wsporto/typesql) | [Postgres Typed SQL](https://github.com/fli/postgres-typed-sql) |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| No codegen | yes | no | no | yes | no | partly | no | partly |
| Live database | yes | partly | yes | yes | yes | partly | yes | no |
| Nullable left joins | yes | partly | no | partly | partly | partly | partly | yes |
| Nullable expressions | yes | partly | no | partly | partly | partly | partly | yes |
| Parameter types | yes | partly | yes | partly | partly | partly | partly | yes |
| Nullable parameters | yes | partly | no | no | no | no | yes | no |
| Cardinality | yes | no | no | no | no | no | partly | partly |
| Nested JSON | yes | no | no | no | no | yes | partly | yes |
| JSON Schema types | yes | no | no | no | no | no | no | no |
| Postgres | yes | yes | yes | yes | yes | yes | yes | yes |
| MySQL | yes | yes | no | yes | yes | no | yes | no |
| SQLite | yes | no | no | yes | yes | no | yes | no |

## Migration tools

Declarative schema diffing and migration safety compared across [Reylo Migrate](https://reylo.dev/docs/migrate) and other migration tools:

| | Reylo Migrate | [Prisma 7](https://www.prisma.io/orm) | [Prisma 8](https://docs.prisma.io/docs/orm/v8) | [Atlas Pro](https://atlasgo.io) | [Drizzle Kit](https://orm.drizzle.team/docs/kit-overview) | [Flyway](https://github.com/flyway/flyway) | [pg-delta](https://github.com/supabase/pg-toolbelt/tree/main/packages/pg-delta) | [Liquibase](https://www.liquibase.com) |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Check constraints | yes | no | yes | yes | yes | no | yes | no |
| Expression indexes | yes | no | yes | yes | yes | no | yes | yes |
| Partial indexes | yes | partly | yes | yes | yes | no | yes | no |
| Generated columns | yes | no | no | yes | yes | no | yes | partly |
| Domains | yes | no | no | yes | no | no | yes | no |
| Views | yes | no | no | yes | yes | no | yes | partly |
| Functions | yes | no | no | yes | no | no | yes | no |
| Triggers | yes | no | no | yes | no | no | yes | no |
| Row level security | yes | no | yes | yes | yes | no | yes | no |
| Extensions | yes | partly | yes | yes | no | no | yes | no |
| Grants | yes | no | no | partly | no | no | yes | no |
| Renames | yes | no | yes | partly | yes | no | yes | no |
| Dependent views | yes | no | no | partly | no | no | yes | no |
| Non-blocking indexes | yes | no | no | partly | no | no | no | no |
| Non-blocking check revalidation | yes | no | no | no | no | no | no | no |
| Drift detection | yes | no | partly | partly | no | partly | partly | no |
| Out-of-order migrations | yes | no | yes | yes | no | yes | no | no |
| Free and open source | yes | yes | yes | no | yes | partly | yes | no |
