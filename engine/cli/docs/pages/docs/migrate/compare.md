# Comparisons

> How Reylo Migrate compares with Prisma, Drizzle Kit, Atlas, pg-delta, Flyway, and Liquibase.

Hover any mark or row name for details (see [Comparisons](https://reylo.dev/docs/compare) for ORM and SQL tool tables):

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

## Comparison guides

Side-by-side differences and migration steps from existing ORMs and SQL toolkits:

  - **[Drizzle](https://reylo.dev/docs/drizzle)**: Compare Reylo Migrate against Drizzle Kit and move your schema and queries incrementally.
  - **[Prisma](https://reylo.dev/docs/prisma)**: Compare Reylo Migrate against Prisma Migrate and adopt Reylo alongside Prisma Client.
  - **[sqlx](https://reylo.dev/docs/sqlx)**: Compare Reylo against sqlx macros and keep sqlx migrations or move to Reylo Migrate.
