# Configuration

> "Configure Reylo in .reylo.yaml: the database URL, env files, type checks, custom codecs, code generators, and migration settings."

Configure Reylo in `.reylo.yaml` or `.reylo.yml` beside `package.json`, `Cargo.toml`, or `go.mod`. Every key is optional:

`.reylo.yaml`:

```yaml
# the dev database Reylo reads your schema from (the default)
direct_url: ${DATABASE_URL}

# the .env files Reylo reads (the default)
env: [.env.local, .env]

# a parameter whose type cannot be inferred is an error (the default)
allow_untyped_params: false

# a Postgres array holds one dimension (the default)
allow_nested_arrays: false

# a comment naming each query's file, for your database's monitoring (the default)
sqlcommenter: true

# the directory of Reylo's files: schema.sql, the migrations and its cache (the default)
dir: reylo
```

Reylo locates your project root automatically from each `.sql` file:

- **Explicit config.** Set `REYLO_CONFIG` to point directly at a config file.
- **Configured package.** Otherwise, Reylo walks up parent manifests and picks the nearest one with a config file or existing `reylo/` folder.
- **Fallback root.** Otherwise, Reylo uses the nearest package manifest outside your home directory.
- **Environment loading.** Reylo loads `.env.local` and `.env` from that root; process environment variables always win.
- **Inline SQL.** Queries passed via `--sql` or stdin resolve from the current working directory.

**Upgrading a monorepo from env-based ownership**

Environment files no longer establish project ownership on their own:

- **Root env files only:** Nested packages without a config or `reylo/` folder now use their nearest manifest. Add a root `.reylo.yaml` to share one project.
- **Nested env files under a configured ancestor:** A nested package with only `.env` files now inherits the ancestor's config and migrations. Add an empty `.reylo.yaml` beside that manifest to keep it separate.

Every value in `.reylo.yaml` expands `${VAR}` and `${VAR:-fallback}` from the environment and `env` files after YAML parsing. Each expanded value takes its key's type (text, boolean, list, or codec name), with empty leaving a non-text key unset:

`.reylo.yaml`:

```yaml
allow_untyped_params: ${LOOSE:-false}
migrate:
  strict_checks: ${STRICT_CHECKS:-true}
```

An unset variable with no fallback fails only when a command reads that key. A variable that is a whole boolean, list, or codec name fails on any read unless given a fallback. Variables in keys or comments stay as written, and substituted values never expand again or add other keys.

## `direct_url`

The dev database Reylo reads your schema from. It defaults to `DATABASE_URL`, and its scheme names the dialect (an ADO.NET connection string is SQL Server's):

**Postgres**, `.env`:

```sh
# or postgresql://
DATABASE_URL=postgres://localhost:5432/app
```

**MySQL**, `.env`:

```sh
# or mariadb://
DATABASE_URL=mysql://root@localhost:3306/app
```

**SQLite**, `.env`:

```sh
# the path starts at package.json
DATABASE_URL=sqlite:./app.db
```

**ClickHouse**, `.env`:

```sh
# or clickhouse+https://, the URL of the HTTP interface
DATABASE_URL=clickhouse+http://default@localhost:8123/app
```

**SQL Server**, `.env`:

```sh
# sqlserver://, mssql://, or an ADO.NET connection string
DATABASE_URL=sqlserver://sa:secret@localhost:1433/app?trustServerCertificate=true
# DATABASE_URL="Server=localhost;Database=app;User ID=sa;Password=secret;TrustServerCertificate=true"
```

Point it at a direct connection, not a pooler. A pooler in transaction mode, such as PgBouncer, can fail to describe a query.

Reylo reads the connection from this URL alone, never from `PGHOST`, `PGPASSWORD` or the other PG variables. Interpolate variables from your environment to build it:

`.reylo.yaml`:

```yaml
# the default is ${DATABASE_URL}
direct_url: postgres:///?host=${PGHOST}&user=${PGUSER}&password=${PGPASSWORD}&dbname=${PGDATABASE}
```

Variables are inserted into the URL as written. Percent-encode any password character outside ASCII letters, digits, and `-._~` in its own variable:

`.reylo.yaml`:

```yaml
# DB_PASSWORD holds p%40ss%2Fw%3Frd, for the password p@ss/w?rd
direct_url: postgres://app:${DB_PASSWORD}@db:5432/app
```

A variable can fall back, as in a shell, when it is unset or empty:

`.reylo.yaml`:

```yaml
direct_url: ${BUILD_DATABASE_URL:-${DATABASE_URL}}
```

To keep a password out of every file, use `$(…)`. It runs a command, such as a password manager's, and puts what it prints in its place. Reylo runs it once per editor session or build, and again when a login is refused.

`.reylo.yaml`:

```yaml
# or $(aws rds generate-db-auth-token …) for a short-lived token
direct_url: postgres://app:$(op read op://dev/db/password)@db:5432/app
```

Shell commands run in `sh` on macOS and Linux, and in a built-in shell on Windows. Pipes, globs, and built-ins like `cat` work on every OS.

A type check or build reads this database, while `.run()` uses the client you pass in. Apply your migrations first in CI and on your host. To type-check a script against production directly:

```sh
DATABASE_URL="$PRODUCTION_URL" node --import reylo/register report.ts
```

The type check reads TLS settings from the URL in `direct_url`:

`.env`:

```sh
# postgres: encrypted, no certificate check
DATABASE_URL=postgres://…/app?sslmode=require
# postgres: the certificate and host checked
DATABASE_URL=postgres://…/app?sslmode=verify-full
# mysql: encrypted, no certificate check
DATABASE_URL=mysql://…/app?ssl-mode=REQUIRED
# mysql: the certificate and host checked
DATABASE_URL=mysql://…/app?ssl-mode=VERIFY_IDENTITY
```

The defaults, and the other settings each reads:

- With no setting, a Postgres connection is encrypted where the server offers it, a SQL Server connection is encrypted, and a MySQL connection isn't.
- Postgres also reads libpq's `sslrootcert`, `sslcert`, `sslkey`, and `channel_binding`, and node-postgres's `ssl=true`.
- MySQL also reads mysql2's `ssl` JSON setting and Prisma's `sslaccept=strict`.
- SQL Server reads `encrypt=false` (login encrypted only, but all of a Microsoft Entra ID sign-in), `encrypt=strict` (TDS 8.0 strict encryption, ignoring `TrustServerCertificate`), `trustServerCertificate=true`, and [`authentication=`](https://reylo.dev/docs/sqlserver#entra-id) for Microsoft Entra ID, in either URL or ADO.NET connection-string spelling.
- A certificate is also checked against the certificates `NODE_EXTRA_CA_CERTS` names, as Node checks it.

## `env`

The `.env` files Reylo reads, relative to `.reylo.yaml`. The first file that sets a variable wins, and the environment wins over every file.

`.reylo.yaml`:

```yaml
# the default is [.env.local, .env]
env: [.env.development, .env]
```

Variables in `env` itself come from the process environment alone, as in `env: [.env.${APP_ENV:-local}, .env]`. Watch builds track changes to the selected project's environment files and to project ownership markers.

Reylo reads them as `dotenv` does. A `#` outside quotes starts a comment, so quote a value that holds one:

`.env`:

```sh
# or mysql://… or sqlite:./path/to/your.db, etc
DATABASE_URL="postgres://app:pa#ss@localhost:5432/app" # the dev database
```

## `allow_untyped_params`

Whether a [parameter whose type cannot be inferred](https://reylo.dev/docs/typescript/inference#a-parameter-nothing-types) may stay `unknown`.

By default it's an error that says to [cast it](https://reylo.dev/docs/typescript/inference#casts).

`.reylo.yaml`:

```yaml
# the default is false
allow_untyped_params: true
```

## `allow_nested_arrays`

Whether Postgres arrays may nest, in a column or a parameter.

Postgres doesn't track array dimensions, so Reylo types arrays as one-dimensional by default. Enabling `allow_nested_arrays` types arrays as `NestedArray<T>` at any depth, while JSON arrays stay `Json[]`.

`.reylo.yaml`:

```yaml
# the default is false
allow_nested_arrays: true
```

## `sqlcommenter`

Reylo appends a [sqlcommenter](https://google.github.io/sqlcommenter/) comment naming each query's file, so tools like Datadog and PlanetScale can group queries by source. Set `sqlcommenter: false` to omit it:

`.reylo.yaml`:

```yaml
# the default is true
sqlcommenter: false
```

On SQLite, the comment opens the query instead. The query's [`.sql`](https://reylo.dev/docs/typescript/api#sql) property leaves the comment out. By default, Postgres receives:

**What Postgres receives for queries/get_user.sql, by default**:

```sql
select id, name, email from users where id = $1::int /*file='queries%2Fget_user.sql'*/
```

## `dir`

The directory beside `.reylo.yaml` that holds Reylo's files. You commit its [migrations](https://reylo.dev/docs/migrate), and its `.cache/` keeps itself out of git.

`.reylo.yaml`:

```yaml
# the default is reylo
dir: db
```

## `js.brand_ids`

TypeScript distinguishes primary-key IDs by default. That applies to [Postgres](https://reylo.dev/docs/postgres#ids), [MySQL](https://reylo.dev/docs/mysql#ids), [SQLite](https://reylo.dev/docs/sqlite#ids) and [SQL Server](https://reylo.dev/docs/sqlserver#ids).

To use plain types for both parameters and results:

`.reylo.yaml`:

```yaml
js:
  brand_ids: false
```

## `js.drivers` (preview)

The JavaScript drivers kept in bundled queries and generated files, in place of the ones Reylo detects. On SQLite, it also sets which drivers the type check prepares statements on:

`.reylo.yaml`:

```yaml
js:
  drivers: [d1]
```

Without `js.drivers`, Reylo reads drivers from `package.json`, including adapters like `@prisma/adapter-libsql` or `@astrojs/db`. When none are listed, every driver is kept. Two cases need no driver package:

- **Node SQLite, Cloudflare D1, and Durable Objects** have no package and stay in every SQLite query. A Cloudflare tool like `wrangler` counts as declaring D1 and Durable Objects.
- **Bun's drivers** are kept when Bun's lockfile, its types, or a `packageManager` field names Bun.

Use npm driver names such as `pg` or `better-sqlite3`, adapters like `@prisma/adapter-pg`, or these built-in names:

| Value | Driver |
| --- | --- |
| `node:sqlite` | Node's built-in SQLite |
| `bun:sqlite` | Bun's SQLite `Database` |
| `bun` | `Bun.sql` |
| `d1` | Cloudflare D1 |
| `durable-object` | Cloudflare Durable Objects SQLite |

Leave wrappers like Drizzle, Knex, and Effect out of `js.drivers`. Reylo keeps them when `package.json` lists them. An unknown name fails the type check and lists the valid names. ClickHouse and SQL Server refuse `js.drivers`, since each uses one client. Preload and Jest always include every driver.

## `js.codecs` (preview)

The TypeScript type of a family of values, in what `.run()` returns and in its parameters. A family you leave out keeps [its default](https://reylo.dev/docs/typescript/primitives):

`.reylo.yaml`:

```yaml
js:
  codecs:
    decimal: decimal.js  # or bignumber.js, big.js, number, or string (the default)
    bytes: string  # base64, or Uint8Array (the default)
    date: Temporal.PlainDate  # or string (the default)
    time: Temporal.PlainTime  # or string (the default)
    datetime: Temporal.PlainDateTime  # or string (the default)
    instant: Temporal.Instant  # or string (the default)
    duration: Temporal.Duration  # or string (the default)
    set: Array  # or Set (the default)
    vector: TypedArray  # number[] if left out
    geometry: GeoJSON  # the database's encoding if left out
    inet: ip-address  # string if left out
```

Each family covers these types:

**Postgres**

| Family | Types |
| --- | --- |
| `decimal` | `numeric`, `money` |
| `bytes` | `bytea` |
| `date` | `date` |
| `time` | `time` |
| `datetime` | `timestamp` |
| `instant` | `timestamptz` |
| `duration` | `interval` |
| `vector` | pgvector's `vector`, `halfvec` |
| `geometry` | PostGIS's `geometry`, `geography` |
| `inet` | `inet`, `cidr` |

**MySQL**

| Family | Types |
| --- | --- |
| `decimal` | `DECIMAL` |
| `bytes` | `BINARY`, `VARBINARY`, `BLOB`, `BIT` wider than 1 |
| `date` | `DATE` |
| `datetime` | `DATETIME`, `TIMESTAMP` |
| `duration` | `TIME` |
| `set` | `SET` |
| `vector` | `VECTOR` |
| `geometry` | `GEOMETRY` |

**SQLite**

| Family | Types |
| --- | --- |
| `bytes` | `BLOB` |

**ClickHouse**

| Family | Types |
| --- | --- |
| `decimal` | `Decimal` |
| `date` | `Date`, `Date32` |
| `instant` | `DateTime`, `DateTime64` |

**SQL Server**

| Family | Types |
| --- | --- |
| `decimal` | `decimal`, `numeric`, `money`, `smallmoney`, with tedious's [`decimalAsString`](https://reylo.dev/docs/sqlserver#decimals) |
| `bytes` | `binary`, `varbinary`, `image`, `rowversion` |
| `date` | `date` |
| `time` | `time` |
| `datetime` | `datetime2`, `datetime`, `smalldatetime` |

A codec refuses a value its type can't hold, and the error names the column:

- A `number` refuses a decimal it can't write back digit for digit, such as `0.12345678901234567`. Its arithmetic still rounds, as a double's does.
- A Temporal class refuses a value it has no form for, such as `infinity` or an interval of a month less a day.
- A big.js value refuses a `numeric` that holds `NaN` or an infinity.
- GeoJSON refuses a geometry with M coordinates or curves.

A parameter takes the codec's type too. A codec reaches nested values, such as an array's elements or a row value's fields. Inside JSON the query builds, `decimal` reaches decimal values; every other value keeps its JSON type.

Some codecs need more of your project:

- A decimal library, named by its package, comes from your own install beside the `.sql` file. For big.js, also install `@types/big.js`. Arithmetic in decimal.js rounds to 20 significant digits unless you raise its `precision`.
- A Temporal codec needs a runtime with a global `Temporal`, and TypeScript's `esnext` lib.
- A vector is a `Float32Array`, or a `Float16Array` for a `halfvec`. A `halfvec` needs a runtime with a global `Float16Array`, and TypeScript's `es2025` lib.
- A geometry is typed by `@types/geojson`, which you install, with its SRID as `srid`. A parameter without an `srid` takes the SRID of the table column it's written to or compared with.
- A network address is an `Address4` or `Address6` from your own install of ip-address.

Sent as JSON, a typed array or an address is an object of its fields. Spread the array, or send the address's `.address`.

A 64-bit integer is always a `bigint`, its one exact type. Cast it in the query where you want a `number`, as `count(*)::int`.

## `generators` (preview)

Third-party code generators run by [`reylo generate`](https://reylo.dev/docs/codegen). Each key names a generator and maps to its command and CLI arguments:

`.reylo.yaml`:

```yaml
generators:
  zod: [node, scripts/gen-zod.ts, --out, src/zod.ts]
```

How `generators` behaves:

- **Built-in generators.** An entry calling `reylo generate:typescript` or `reylo generate:rust-sqlx` runs that built-in from your project root with the same `reylo` binary (such as `queries: [reylo, generate:typescript, src/queries, --out, src/queries.ts]`). No entry names are reserved.
- **Command lists.** Every entry needs a non-empty command list. Reylo expands `${VAR}` and `${VAR:-fallback}` in command arguments, refusing an unset variable only when that generator runs. Each command spawns from your project root with your resolved `.env` environment.
- **Execution order.** Running `reylo generate` runs every generator sequentially by name (or only those named with `-g`), analyzing your schema and queries once, when the first one that isn't a built-in runs.
- **Protocol.** Every other generator receives your database schema and analyzed queries over [JSON-RPC on stdio](https://reylo.dev/docs/codegen#custom-codegen) and writes its own files.

## `shadow_url`

The server where [migrations](https://reylo.dev/docs/migrate) build their shadow databases, for a database whose own server refuses `create database`:

`.reylo.yaml`:

```yaml
# the default is the database's own server
shadow_url: ${SHADOW_URL}
```

On [Aurora DSQL](https://reylo.dev/docs/aurora-dsql#shadow-clusters), leave it unset: each shadow is a cluster of its own.

## `migrate.schema` (preview)

The desired schema's SQL for [migrations](https://reylo.dev/docs/migrate), read in place of `reylo/schema.sql`. Like [`direct_url`](https://reylo.dev/docs/configuration#direct_url), it also runs `$(command)` substitutions and keeps their output in memory:

`.reylo.yaml`:

```yaml
migrate:
  schema: $(npx drizzle-kit export)
```

Combine hand-written and generated SQL files:

`.reylo.yaml`:

```yaml
migrate:
  # a hand-written file plus one a generator writes
  schema: $(cat schema/tables.sql schema/melange.generated.sql)
```

Mix inline SQL with command output:

`.reylo.yaml`:

```yaml
migrate:
  schema: |
    create table users (id bigint primary key, email text not null);
    $(cat schema/generated.sql)
```

How `migrate.schema` behaves across commands:

- **Schema commands.** Every command that reads `schema.sql` runs this command instead. The lockfile checksums the output to catch unmigrated changes.
- **Deploys stay standalone.** Running `reylo migrate deploy` or bundled migrations never runs the command. Running `deploy --dry-run` in CI does, so install what the command needs there.
- **One schema source.** Having `reylo/schema.sql` beside `migrate.schema` is refused by every command. Running `reylo migrate init` with the key set writes `init.sql` and the lockfile, with no `schema.sql`.
- **Errors and empty output.** A command that fails or prints nothing is refused. That catches tools like `prisma migrate diff` when they exit 0 with empty output.
- **Watch mode.** Calling `reylo db push --watch` re-runs the command when any file not ignored by git changes.

## `migrate.exclude` (preview)

The objects [migrations](https://reylo.dev/docs/migrate) leave out of your database, as they leave out [other tools' objects](https://reylo.dev/docs/migrate/cli#init). A name may use `*` for any run of characters and `?` for one:

`.reylo.yaml`:

```yaml
migrate:
  exclude:
    tables: [public.sync_state, public.etl_*]
    # postgres names a trigger with its table
    triggers: [public.orders.audit_*]
```

On Postgres, a table's, a trigger's or a routine's name starts with its schema, and a schema's, a publication's or an event trigger's is the name alone. On MySQL and SQLite, every name is the name alone. A partition goes with its partitioned table. A key your database has none of is an error:

| Key | Postgres | MySQL | SQLite |
| --- | --- | --- | --- |
| `schemas` | ✓ | | |
| `tables`, with views and sequences | ✓ | ✓ | ✓ |
| `triggers` | ✓ | ✓ | |
| `functions`, each overload | ✓ | ✓ | |
| `procedures` | ✓ | ✓ | |
| `publications` | ✓ | | |
| `event_triggers` | ✓ | | |
| `events` | | ✓ | |

Setting `migrate.exclude` on SQL Server isn't supported while SQL Server is in preview.

## `migrate.strict_checks` (preview)

On Postgres, `reylo migrate new` prepends a non-blocking pre-check to split `CHECK` and `SET NOT NULL` migrations by default. Set `migrate.strict_checks: false` to leave it out:

`.reylo.yaml`:

```yaml
migrate:
  strict_checks: false
```

The pre-check runs before `ADD CONSTRAINT … NOT VALID`, so bad existing rows roll back the migration without blocking writes. Override the setting for one command with `--no-strict-checks` or `--strict-checks`.

## `migrate.allow` (preview)

Schema lint rules to silence project-wide across `reylo migrate new`, `reylo db push`, and `reylo migrate deploy --dry-run`:

`.reylo.yaml`:

```yaml
migrate:
  allow: [missing-primary-key]
```

Set `all` to silence every current and future schema lint rule without affecting other migration checks:

`.reylo.yaml`:

```yaml
migrate:
  allow: all
```

Omitting the key or setting `[]` silences no rules, and pre-existing findings are already ignored. Pass `--allow` or `-a` for a single migration, push, or watch session. Hand-written migrations take named `-- allow: <rule>` headers ([schema checks](https://reylo.dev/docs/migrate/cli#new)).
