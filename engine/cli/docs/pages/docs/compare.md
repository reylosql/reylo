# Comparison

> How Reylo compares with Prisma, Drizzle, Kysely and TypeORM, and with sqlc, sqlx, PgTyped, Prisma TypedSQL, SafeQL, TypeSQL and Postgres Typed SQL.

Hover a cross or half circle to see why, or a row's name to see what it asks.

## ORMs and query builders

ORMs and query builders get their types from a schema kept in your code.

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

SQL-first tools infer types from `.sql` files or tagged templates using codegen, compiler plugins, or macros.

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
