# Deployment

> Type-check and build Reylo queries in CI, frameworks, and hosted databases. GitHub Actions workflows for Postgres, MySQL, SQLite, and D1, plus build-before-migrate hosts.

Reylo's type check and build read your schema from a live database. Pick a framework or database host below, or start with the [GitHub Actions workflow](https://reylo.dev/docs/deployment#github-actions).

## Frameworks and runtimes

How to set up Reylo's build plugin in your framework or runtime:

  - **[Next.js](https://reylo.dev/docs/nextjs)**: App Router config wrapper, server-only SQL imports, and build-time type checking.
  - **[Cloudflare Hyperdrive](https://reylo.dev/docs/hyperdrive)**: Pooled Postgres and MySQL connections inside Cloudflare Workers.

## Database hosts

Connection strings, drivers, and CI setup for each hosted database:

  - **[Neon](https://reylo.dev/docs/neon)**: Direct vs. pooled URLs, serverless HTTP and WebSocket drivers, and preview branches.
  - **[Supabase](https://reylo.dev/docs/supabase)**: Session poolers, local CLI workflows, exact floats, and Row Level Security.
  - **[Durable Objects](https://reylo.dev/docs/durable-objects)**: Per-object synchronous SQLite queries and embedded constructor migrations.
  - **[PlanetScale](https://reylo.dev/docs/planetscale)**: MySQL and Postgres drivers, local schema servers, and Insights.
  - **[Prisma Postgres](https://reylo.dev/docs/prisma-postgres)**: Direct and pooled connection strings, pg and postgres.js setup, and roles.
  - **[Cloudflare D1](https://reylo.dev/docs/d1)**: Vite plugin, local SQLite type checking, batches, and Wrangler migrations.
  - **[Turso](https://reylo.dev/docs/turso)**: libSQL client queries, local type checking, vectors, and Turso's engine.
  - **[Aurora DSQL](https://reylo.dev/docs/aurora-dsql)** (preview): IAM login tokens, typing queries against a cluster, and DSQL limits.

## CI overview

Reylo's type check runs in CI as it does on your machine, against a database the job starts:

| | |
| --- | --- |
| Database | A throwaway one the job starts: a service container, or a file for SQLite |
| Schema | Your migrations or a schema file, applied before the type check |
| Connection | `DATABASE_URL` in the job's environment, or [`direct_url`](https://reylo.dev/docs/configuration#direct_url) |
| Commands | The type check, then your build and your tests |
| Build-before-migrate hosts | A shadow of the schema the deploy leaves ([below](https://reylo.dev/docs/deployment#build-before-migrate)) |
| Cache | Keep `reylo/.cache/` in your CI cache to skip re-analyzing unchanged queries |

## GitHub Actions

Start Postgres as a service container, and point `DATABASE_URL` at it:

`.github/workflows/ci.yml`:

```yaml
on: [push, pull_request]
jobs:
  check:
    runs-on: ubuntu-latest
    services:
      postgres:
        image: postgres:18
        env:
          POSTGRES_PASSWORD: postgres
        ports: ["5432:5432"]
        # wait until postgres accepts connections
        options: >-
          --health-cmd pg_isready
          --health-interval 2s
          --health-retries 30
    env:
      DATABASE_URL: postgres://postgres:postgres@localhost:5432/postgres
```

Then apply your schema, and run the type check, the build, and your tests:

**TypeScript**, `.github/workflows/ci.yml`:

```yaml
jobs:
  check:
    # ...
    steps:
      - uses: actions/checkout@v7
      - uses: actions/setup-node@v7
        with: { node-version: 24 }
      - run: npm ci
      # your migrations, or a schema file
      - run: psql "$DATABASE_URL" -v ON_ERROR_STOP=1 -f schema.sql
      # tsc --noEmit --runExternalCode
      - run: npm run typecheck
      - run: npm run build
      - run: npm test
```

**Rust**, `.github/workflows/ci.yml`:

```yaml
jobs:
  check:
    # ...
    steps:
      - uses: actions/checkout@v7
      - uses: dtolnay/rust-toolchain@stable
      # your migrations, or a schema file
      - run: psql "$DATABASE_URL" -v ON_ERROR_STOP=1 -f schema.sql
      # each #[reylo::sqlx::sql] reads the database as the crate compiles
      - run: cargo build
      - run: cargo test
```

About this workflow:

- The build reads the database too. Reylo's plugins read each query's types from it as they bundle the query, and `next build` runs the type check itself. In Rust, `cargo build` is the type check.
- A `DATABASE_URL` in the environment wins over your `.env` files. A `direct_url` in `.reylo.yaml` wins over both. If yours names a database, point it at a variable the job sets.
- Reylo's engine is an optional dependency, installed for the runner's platform, so don't install with `--omit=optional`.
- Reylo caches each query's analysis in `reylo/.cache/`, which git ignores. If you revert a migration, Reylo can reuse the previous analysis once the schema matches again. A fresh checkout has no cache.

## Schema

Apply your schema with the tool you already use, before the type check:

**Reylo Migrate**, `.github/workflows/ci.yml`:

```yaml
steps:
  # ...
  - run: npx reylo migrate deploy
  - run: npm run typecheck
```

**Prisma 8**, `.github/workflows/ci.yml`:

```yaml
steps:
  # ...
  - run: npx prisma db migrate
  - run: npm run typecheck
```

**Prisma 7**, `.github/workflows/ci.yml`:

```yaml
steps:
  # ...
  - run: npx prisma migrate deploy
  - run: npm run typecheck
```

**Drizzle Kit**, `.github/workflows/ci.yml`:

```yaml
steps:
  # ...
  - run: npx drizzle-kit migrate
  - run: npm run typecheck
```

**SQL files**, `.github/workflows/ci.yml`:

```yaml
steps:
  # ...
  - run: |
      for file in migrations/*.sql; do
        psql "$DATABASE_URL" -v ON_ERROR_STOP=1 -f "$file"
      done
  - run: npm run typecheck
```

A job that skips this step fails on the first table a query reads:

```text
queries/get_user.sql(1,29): error reylo6: relation "users" does not exist (42P01)
```

## MySQL

Start MySQL in place of Postgres, and apply the schema with its client:

`.github/workflows/ci.yml`:

```yaml
jobs:
  check:
    # ...
    services:
      mysql:
        image: mysql:8.4
        env:
          MYSQL_ALLOW_EMPTY_PASSWORD: "yes"
          MYSQL_DATABASE: app
        ports: ["3306:3306"]
        options: >-
          --health-cmd "mysqladmin ping -h 127.0.0.1 --silent"
          --health-interval 2s
          --health-retries 60
    env:
      DATABASE_URL: mysql://root@127.0.0.1:3306/app
    steps:
      # ...
      # tcp, not localhost's socket
      - run: mysql -h 127.0.0.1 -u root app < schema.sql
      - run: npm run typecheck
```

## SQLite

SQLite needs no service. Build the database file in a step:

`.github/workflows/ci.yml`:

```yaml
jobs:
  check:
    # ...
    env:
      # the path starts at package.json
      DATABASE_URL: sqlite:./app.db
    steps:
      # ...
      # or your migrations
      - run: sqlite3 app.db < schema.sql
      - run: npm run typecheck
```

## Cloudflare D1

Run your migrations on the local database before the type check:

`.github/workflows/ci.yml`:

```yaml
steps:
  # ...
  - run: npx reylo migrate deploy
  - run: npm run typecheck
  - run: npm run build
```

The type check reads the local SQLite file named by [`direct_url`](https://reylo.dev/docs/d1#local-database), so CI needs no Cloudflare account. The same workflow applies to [Durable Objects](https://reylo.dev/docs/durable-objects).

## Build-before-migrate hosts

A host that builds before it migrates, such as Vercel, would type your build against production's old schema. With Reylo Migrate, run the build on a dry run of the deploy, then deploy:

```sh
reylo migrate deploy --dry-run -- next build
reylo migrate deploy
```

The dry run replays your database's migrations and the pending ones into a shadow database, which is dropped when the build exits. If the dry run refuses the deploy, the build fails before it starts. If your database's role can't create databases, set [`shadow_url`](https://reylo.dev/docs/configuration#shadow_url).

With another migration tool, build against a database of your own:

1. Create an empty database.
2. Run your migrations into it, which also tries each one before it reaches production.
3. Run the build with [`direct_url`](https://reylo.dev/docs/configuration#direct_url) pointed at that database.
4. Drop it.
5. Migrate your deployment's own database.

[Vercel](https://reylo.dev/docs/vercel), [Render](https://reylo.dev/docs/render), [Railway](https://reylo.dev/docs/railway), and [Fly.io](https://reylo.dev/docs/fly) all build first.

Pages the build prerenders still query production, before it's migrated. Render a page that reads a new column on each request.

## Offline builds and cache

Reylo caches its analysis of each query in `reylo/.cache/`, never rows or query results. Offline, it looks up your exact SQL there. It can't tell if your schema changed, so it warns you:

```text
reylo: cannot connect to the database at localhost:5432/app (DATABASE_URL in .env): connection refused; building from reylo/.cache/, analyzed 2026-11-07
```

Suppose `select email from users` is cached while `email` is `NOT NULL`, and a later migration allows `NULL`. A live check catches that change. An offline build of the same SQL still compiles, with non-nullable types. Query hovers show the offline fallback too.

Which entries Reylo reads depends on your URL (`direct_url` comes before `DATABASE_URL` and `.env`):

- **Exact entry match:** Offline, an entry must match the SQL text, the dialect, the engine's fingerprint, and the format. If none does, the build fails.
- **Reachable database:** Reylo reuses a cached analysis if the live schema's fingerprint matches, even after a reverted migration. If not, it analyzes the query again. Rejected SQL, a bad config, or a login error fails the build, with no fallback to the cache.
- **No URL set:** Reylo reads the newest compatible entry for each statement, so entries may come from different databases. A cached error counts only if no database accepted the statement.
- **Unreachable server:** If a server's URL is unreachable, Reylo reads only the entries cached for that same database.
- **Missing SQLite file:** Reylo tries that file's entry first, then the newest compatible entry from another path. If you pass `--url` to the CLI, it doesn't try other paths.

To read only `reylo/.cache/`, even when your database is reachable, export `REYLO_OFFLINE=1`. It's the same variable for TypeScript and Rust. Set it in the process environment, not in `.env` or `.reylo.yaml`:

```sh
REYLO_OFFLINE=1 npm run build
```

A fresh host has no `reylo/.cache/`, since git ignores it. There, [run the build on a deploy dry run](https://reylo.dev/docs/deployment#build-before-migrate) instead.

To check migrations in [CI](https://reylo.dev/docs/deployment#github-actions), point the job at a migrated database. Export `REYLO_REQUIRE_LIVE=1` to fail when Reylo can't check the database:

```sh
REYLO_REQUIRE_LIVE=1 tsc --noEmit --runExternalCode
```

Set it in the process environment, not in `.env` or `.reylo.yaml`. Only 0 and 1 are valid. The default is 0. It covers TypeScript checks and builds, Rust macros and build scripts, and both generators. You can still keep `reylo/.cache/` across runs when the schema matches.

Running `reylo analyze` checks `.sql` files (or `--sql` and stdin) against a live database.

## Errors

A query that doesn't match the schema fails the job, at its line and column:

```text
queries/get_user.sql(1,18): error reylo6: column "emial" does not exist (42703)
```

The build fails on the same error. A caller that reads a column the query no longer returns fails the type check too.
