# Configuration

> "Configure Reylo in .reylo.yaml: the database URL, env files, type checks, custom codecs, scripts, and migration settings."

Configure Reylo with a `.reylo.yaml` (or `.reylo.yml`) file. All keys are optional:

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

Reylo finds your project root from each `.sql` file:

- **Explicit config.** Set `REYLO_CONFIG` to point directly at a config file.
- **Nearest config.** Otherwise, Reylo walks up from the file to the first folder with a `.reylo.yaml`. A package with a `reylo/` folder of migrations counts too.
- **Fallback root.** Otherwise, Reylo uses the nearest `package.json`, `Cargo.toml`, or `go.mod` outside your home directory.
- **Environment loading.** Reylo loads `.env.local` and `.env` from that root. Existing environment variables are never overridden.
- **Inline SQL.** Queries from `--sql`, stdin, or `reylo sql` use the current working directory.

**Upgrading a monorepo from env-based ownership**

An `.env` file alone no longer makes a folder its own project:

- **Root env files only:** Nested packages without a config or `reylo/` folder now use their nearest manifest. To share one project, add a root `.reylo.yaml`.
- **Nested env files under a configured ancestor:** A nested package with only `.env` files now inherits the ancestor's config and migrations. To keep it separate, add an empty `.reylo.yaml` beside its manifest.
- **A config above a package:** A `.reylo.yaml` now applies to the packages below it, even with no `package.json` beside it. To keep a package separate, add an empty `.reylo.yaml` to it.

Use `${VAR}` or `${VAR:-fallback}` in any value. Variables come from the environment and your `env` files, and are expanded after the YAML is parsed. The result takes the key's type (text, boolean, list, or codec name). An empty result leaves a non-text key unset:

`.reylo.yaml`:

```yaml
allow_untyped_params: ${LOOSE:-false}
migrate:
  strict_checks: ${STRICT_CHECKS:-true}
```

How variables behave:

- **Unset variables.** With no fallback, it's an error only when a command reads that key. If the variable is a whole boolean, list, or codec name, it's an error on every read of the file.
- **Keys and comments.** Variables here are left as written.
- **Expanded values.** They're never expanded again, and can't add other keys.

## Multiple databases

Give each database a folder with its own `.reylo.yaml`:

```text
package.json
tsconfig.json
.env
src/source/.reylo.yaml
src/source/orders.sql
src/target/.reylo.yaml
src/target/add_order.sql
```

Each file names its database, and the app's `.env`:

`src/source/.reylo.yaml`:

```yaml
direct_url: ${SOURCE_DB_URL}
env: [../../.env]
```

`src/target/.reylo.yaml`:

```yaml
direct_url: ${TARGET_DB_URL}
env: [../../.env]
```

Run each query on its own connection:

```ts
import { reylo } from "reylo/adapters/pg";
import orders from "./source/orders.sql";
import addOrder from "./target/add_order.sql";

const source = reylo(sourcePool);
const target = reylo(targetPool);

for (const order of await source.run(orders)) {
  await target.run(addOrder, order);
}
```

Each folder has its own migrations and [scripts](https://reylo.dev/docs/configuration#scripts). Run their commands from inside it:

```sh
cd src/source
npx reylo migrate dev
npx reylo run zod
```

## `direct_url`

The URL of your dev database. Defaults to `DATABASE_URL`. The dialect is inferred from the scheme. An ADO.NET connection string means SQL Server:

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
# relative to .reylo.yaml, or package.json without one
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

Use a direct connection. Describing queries can fail with a pooler like PgBouncer in transaction mode.

Reylo ignores `PGHOST`, `PGPASSWORD`, and the other PG variables. To construct the URL from environment variables, use string interpolation:

`.reylo.yaml`:

```yaml
# the default is ${DATABASE_URL}
direct_url: postgres:///?host=${PGHOST}&user=${PGUSER}&password=${PGPASSWORD}&dbname=${PGDATABASE}
```

Variables are inserted as is. In a password's own variable, percent-encode any character that isn't an ASCII letter, a digit, or one of `-._~`:

`.reylo.yaml`:

```yaml
# DB_PASSWORD holds p%40ss%2Fw%3Frd, for the password p@ss/w?rd
direct_url: postgres://app:${DB_PASSWORD}@db:5432/app
```

Set a fallback for an unset or empty variable with `:-`, as in a shell:

`.reylo.yaml`:

```yaml
direct_url: ${BUILD_DATABASE_URL:-${DATABASE_URL}}
```

To avoid storing a password in plaintext, use `$(…)` to insert the output of a command. This works with password managers and short-lived cloud tokens. The command runs once per editor session or build, and again if your database rejects the login.

`.reylo.yaml`:

```yaml
# or $(aws rds generate-db-auth-token …) for a short-lived token
direct_url: postgres://app:$(op read op://dev/db/password)@db:5432/app
```

Shell commands run in `sh` on macOS and Linux, and in a built-in shell on Windows. Pipes, globs, and built-ins like `cat` work on every OS.

Type checks and builds read this database. At run time, `.run()` uses the client you pass in. In CI and on your host, apply your migrations first. To type-check a script directly against production:

```sh
DATABASE_URL="$PRODUCTION_URL" node --import reylo/register report.ts
```

To configure TLS for the type check, add settings to the URL:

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

Defaults and other settings:

- **Defaults.** Postgres connections are encrypted if the server offers it. SQL Server connections are encrypted. MySQL connections aren't.
- **Postgres.** Also reads libpq's `sslrootcert`, `sslcert`, `sslkey`, and `channel_binding`, and node-postgres's `ssl=true`.
- **MySQL.** Also reads mysql2's `ssl` JSON setting and Prisma's `sslaccept=strict`.
- **SQL Server.** Write settings as in a URL or an ADO.NET connection string:
  - With `encrypt=false`, only the login is encrypted. A Microsoft Entra ID sign-in is encrypted in full.
  - With `encrypt=strict`, it uses TDS 8.0 strict encryption and ignores `TrustServerCertificate`.
  - It also reads `trustServerCertificate=true`, and [`authentication=`](https://reylo.dev/docs/sqlserver#entra-id) for Microsoft Entra ID.
- **Extra certificates.** Certificates in `NODE_EXTRA_CA_CERTS` are trusted too, as in Node.

## `env`

The `.env` files to load, relative to `.reylo.yaml`. Earlier files take precedence. Existing environment variables are never overridden.

`.reylo.yaml`:

```yaml
# the default is [.env.local, .env]
env: [.env.development, .env]
```

Variables in `env` itself only come from the process environment, as in `env: [.env.${APP_ENV:-local}, .env]`. Watch builds pick up changes to these files, and to the files that decide a query's project.

Files are parsed the way `dotenv` does it. An unquoted `#` starts a comment, so quote any value that contains one:

`.env`:

```sh
# or mysql://… or sqlite:./path/to/your.db, etc
DATABASE_URL="postgres://app:pa#ss@localhost:5432/app" # the dev database
```

## `allow_untyped_params`

By default, you'll get an error if a [parameter's type can't be inferred](https://reylo.dev/docs/typescript/inference#a-parameter-nothing-types). Add a [cast](https://reylo.dev/docs/typescript/inference#casts) to fix it. To type these parameters as `unknown` instead, set this to `true`:

`.reylo.yaml`:

```yaml
# the default is false
allow_untyped_params: true
```

## `allow_nested_arrays`

By default, Postgres arrays are typed as one-dimensional, because Postgres doesn't track array dimensions. To allow nested arrays in columns, parameters, and JSON your query builds, set this to `true`. Arrays are then typed as `NestedArray<T>`, or `Vec<Nested<T>>` in Rust, at any depth. JSON arrays keep one dimension:

`.reylo.yaml`:

```yaml
# the default is false
allow_nested_arrays: true
```

## `sqlcommenter`

Adds a comment to each query with the name of its file, in [sqlcommenter](https://google.github.io/sqlcommenter/) format. Tools like Datadog and PlanetScale use this to group queries by file. Set to `false` to disable:

`.reylo.yaml`:

```yaml
# the default is true
sqlcommenter: false
```

On SQLite, the comment goes at the start of the query. It isn't included in the query's [`.sql`](https://reylo.dev/docs/typescript/api#sql) property. By default, Postgres receives:

**What Postgres receives for queries/get_user.sql, by default**:

```sql
select id, name, email from users where id = $1::int /*file='queries%2Fget_user.sql'*/
```

## `dir`

The directory for Reylo's files, beside `.reylo.yaml`. Commit its [migrations](https://reylo.dev/docs/migrate). Git ignores its `.cache/` by default.

`.reylo.yaml`:

```yaml
# the default is reylo
dir: db
```

## `js.brand_ids`

By default, TypeScript tells one table's primary-key IDs from another's. This applies to [Postgres](https://reylo.dev/docs/postgres#ids), [MySQL](https://reylo.dev/docs/mysql#ids), [SQLite](https://reylo.dev/docs/sqlite#ids), and [SQL Server](https://reylo.dev/docs/sqlserver#ids). For plain types in parameters and results, set this to `false`:

`.reylo.yaml`:

```yaml
js:
  brand_ids: false
```

## `js.codecs` (preview)

The TypeScript type for each family of values, in results and parameters. Families you leave out keep their [default](https://reylo.dev/docs/typescript/primitives):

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
    zoned_datetime: Temporal.ZonedDateTime  # or string (the default)
    duration: Temporal.Duration  # or string (the default)
    set: Array  # or Set (the default)
    vector: TypedArray  # or Array (the default)
    geometry: GeoJSON  # the database's encoding if left out
    inet: ip-address  # or string (the default)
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
| `inet` | `IPv4`, `IPv6` |

**SQL Server**

| Family | Types |
| --- | --- |
| `decimal` | `decimal`, `numeric`, `money`, `smallmoney`, with tedious's [`decimalAsString`](https://reylo.dev/docs/sqlserver#decimals) |
| `bytes` | `binary`, `varbinary`, `image`, `rowversion` |
| `date` | `date` |
| `time` | `time` |
| `datetime` | `datetime2`, `datetime`, `smalldatetime` |
| `zoned_datetime` | `datetimeoffset` |

Codecs reject values their type can't hold. The error names the column:

- A `number` rejects a decimal it can't write back digit for digit, such as `0.12345678901234567`. Arithmetic still rounds, as with any double.
- A Temporal class rejects values it can't represent, such as `infinity`, or an interval of a month less a day.
- With big.js, a `numeric` can't be `NaN` or infinite.
- GeoJSON rejects geometries with M coordinates or curves.

Parameters take the codec's type too. A time finer than the database keeps, such as `Temporal.Now.instant()`, is cut to its precision. Codecs also apply to nested values, such as array elements or a row value's fields.

Codecs apply inside JSON your query builds too. To keep one field a string, cast it to text:

`post_dates.sql`:

```sql
select jsonb_build_object(
  'posted_at', posted_at,       -- Temporal.Instant
  'edited_at', edited_at::text  -- string
) as dates
from posts
```

In a [JSON Schema](https://reylo.dev/docs/typescript/inference#json-parameters), a string uses the codec its `format` names:

| Format | Family |
| --- | --- |
| `date-time` | `instant`, or `zoned_datetime` on SQL Server |
| `date-time-local` | `datetime` |
| `date` | `date` |
| `time-local` | `time` |
| `duration` | `duration` |

Some codecs need extra setup:

- **Decimals.** Install the library beside the `.sql` file, and use its package name. For big.js, also install `@types/big.js`. In decimal.js, arithmetic rounds to 20 significant digits unless you raise its `precision`.
- **Temporal.** Needs a runtime with a global `Temporal`. If your project installs `temporal-spec`, load its global types yourself.
- **Offsets.** A `datetimeoffset` parameter in a named zone is rejected, since the column keeps only the offset. Pass `value.withTimeZone(value.offset)`. Reading one [waits on the driver](https://reylo.dev/docs/sqlserver#dates-and-times), and gives its offset as the time zone, such as `+05:30`.
- **Vectors.** Typed as `Float32Array`, or `Float16Array` for a `halfvec`. A `halfvec` needs a runtime with a global `Float16Array`.
- **Geometries.** Install `@types/geojson`. The SRID is in `srid`. If a parameter has no `srid`, it takes the SRID of the table column it's written to or compared with. In `::rows(…)`, set it on each value.
- **Network addresses.** Install ip-address. Typed as its `Address4` or `Address6`.
- **Base64.** A [filter](https://reylo.dev/docs/typescript/dynamic-queries#filters) binds it as plain text. Decode it there: `decode(${hash}, 'base64')` on Postgres, `from_base64(${hash})` on MySQL.

Typed arrays and addresses turn into objects in JSON. To send one, spread the array, or use the address's `.address`.

64-bit integers are always `bigint`, the only type that holds them exactly. For a `number`, cast in the query, as in `count(*)::int`.

## `rust.codecs` (preview)

The Rust type for each family of values, in results and parameters:

`.reylo.yaml`:

```yaml
rust:
  codecs:
    dates: chrono  # or jiff, time
    decimal: bigdecimal  # or rust_decimal, String
    inet: ipnet  # or ipnetwork
    instant: String  # or the type from `dates` if left out
```

Each family covers these types:

| Family | Types |
| --- | --- |
| `dates` | dates, times, timestamps, and ranges of them, plus intervals with `jiff` |
| `decimal` | `numeric` in Postgres, `DECIMAL` in MySQL, `Decimal` in ClickHouse, every decimal and money type in SQL Server |
| `inet` | `inet` and `cidr` in Postgres |

A library also needs its [feature](https://reylo.dev/docs/rust#install) in `Cargo.toml`. If the feature is off, a query that reads such a value fails to compile. Families you leave out use the library your crate turns on.

One kind of date or time can be a `String` instead. Its own key wins over `dates`:

| Family | Types |
| --- | --- |
| `date` | `date` |
| `time` | `time` and `timetz` in Postgres, `time` in SQL Server |
| `datetime` | `timestamp` in Postgres, `DATETIME` in MySQL, `datetime2`, `datetime`, and `smalldatetime` in SQL Server |
| `instant` | `timestamptz` in Postgres, `TIMESTAMP` in MySQL, `DateTime` and `DateTime64` in ClickHouse |
| `zoned_datetime` | `datetimeoffset` in SQL Server |
| `duration` | `interval` in Postgres, `TIME` in MySQL |

A `String` is the same text TypeScript gets, and needs no library. So it holds the values a library's type rejects, such as `infinity` or a numeric's `NaN`:

`src/main.rs`:

```rust
let event = get_event::Query { since: "2026-12-29T10:11:12Z" }.run(&pool).await?;

event.starts_at; // "2026-12-30T08:00:00.000000Z"
event.length;    // "PT1H30M"
event.price;     // "12.50"
```

A parameter takes the same text as a `&str`. Any other text is an error before the query is sent.

- **SQLite.** The text is the one the column stores.
- **MySQL.** A `TIMESTAMP` ends in `Z`, which TypeScript's text leaves out. Keep the session in UTC, as sqlx opens it.
- **Finer times.** A column still rounds a time finer than it keeps. On MySQL, write `:at::datetime(0)` to cut it instead.

## `scripts` (preview)

Your own scripts, run by name with [`reylo run`](https://reylo.dev/docs/reylo/cli#reylo-run). Map each name to a command and its arguments:

`.reylo.yaml`:

```yaml
scripts:
  zod: [node, scripts/zod.ts, --out, src/zod.ts]
  lint: [node, scripts/lint.ts]
```

Run one or more:

```sh
reylo run zod lint
```

How `scripts` behaves:

- **Input.** Each script reads your database schema and analyzed queries from stdin, as [JSON](https://reylo.dev/docs/protocol#reylo-run-input).
- **Command lists.** The list can't be empty. Arguments can use `${VAR}` and `${VAR:-fallback}`. An unset variable is an error only when that script runs.
- **Environment.** Scripts run from your project root, with the variables from your `.env` files.
- **Reylo commands.** A script can be one of Reylo's own, like [`reylo generate:typescript`](https://reylo.dev/docs/typescript/codegen) or [`reylo generate:rust-sqlx`](https://reylo.dev/docs/rust#codegen), as in `queries: [reylo, generate:typescript, src/queries, --out, src/queries.ts]`. It runs with the same `reylo` binary.
- **Old name.** The `generators` key is deprecated. Its entries run with [`reylo generate`](https://reylo.dev/docs/codegen#reylo-generate), which is deprecated too.

## `shadow_url`

The server where [migrations](https://reylo.dev/docs/migrate) build their shadow databases. Set this if your database's own server refuses `create database`:

`.reylo.yaml`:

```yaml
# the default is the database's own server
shadow_url: ${SHADOW_URL}
```

On [Aurora DSQL](https://reylo.dev/docs/aurora-dsql#shadow-clusters), leave it unset. Each shadow is its own cluster.

## `migrate.schema` (preview)

The SQL for your desired schema, used by [migrations](https://reylo.dev/docs/migrate) in place of `reylo/schema.sql`. Like [`direct_url`](https://reylo.dev/docs/configuration#direct_url), it can run commands with `$(…)`. Their output stays in memory:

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
  schema: $(cat reylo/schema.sql reylo/melange.generated.sql)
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

- **Schema commands.** Every command that reads `schema.sql` runs this command instead. The lockfile has a checksum of its output, to catch unmigrated changes.
- **Deploys stay standalone.** Running `reylo migrate deploy` or bundled migrations never runs the command. Running `deploy --dry-run` does, so install what the command needs in CI.
- **No stray `schema.sql`.** Every command refuses a `reylo/schema.sql` that `migrate.schema` doesn't name. With the key set, `reylo migrate init` writes `init.sql` and the lockfile, but no `schema.sql`.
- **Errors and empty output.** It's an error if the command fails or prints nothing. This catches tools like `prisma migrate diff` when they exit 0 with empty output.
- **Watch mode.** With `reylo db push --watch`, the command runs again when any file changes, unless Git ignores it.

## `migrate.exclude` (preview)

Objects for [migrations](https://reylo.dev/docs/migrate) to ignore, as they already ignore [other tools' objects](https://reylo.dev/docs/migrate/cli#init). In a name, `*` matches any run of characters, and `?` matches one:

`.reylo.yaml`:

```yaml
migrate:
  exclude:
    tables: [public.sync_state, public.etl_*]
    # postgres names a trigger with its table
    triggers: [public.orders.audit_*]
```

On Postgres, include the schema in the names of tables, triggers, and routines. A plain name without one is an error. Schemas, publications, and event triggers are just the name. On MySQL and SQLite, everything is just the name. Partitions go with their partitioned table. A key your database doesn't have is an error:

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

Not supported while SQL Server is in preview.

## `migrate.strict_checks` (preview)

On Postgres, `reylo migrate new` adds a non-blocking pre-check to the start of split `CHECK` and `SET NOT NULL` migrations. To leave it out, set this to `false`:

`.reylo.yaml`:

```yaml
migrate:
  strict_checks: false
```

The pre-check runs before `ADD CONSTRAINT … NOT VALID`. If existing rows fail it, the migration rolls back without blocking writes. To override this for one command, pass `--no-strict-checks` or `--strict-checks`.

## `migrate.allow` (preview)

Schema lint rules to silence project-wide across `reylo migrate new`, `reylo db push`, and `reylo migrate deploy --dry-run`:

`.reylo.yaml`:

```yaml
migrate:
  allow: [missing-primary-key]
```

To silence every schema lint rule, including future ones, use `all`. Other migration checks still run:

`.reylo.yaml`:

```yaml
migrate:
  allow: all
```

By default (or with `[]`), no rules are silenced. Existing findings are already ignored. For a single migration, push, or watch session, pass `--allow` or `-a`. In a hand-written migration, add a named `-- allow: <rule>` header ([schema checks](https://reylo.dev/docs/migrate/cli#new)).
