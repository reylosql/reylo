# CLI

> Every command and flag of the reylo command, with where each is covered.

Install the `reylo` CLI globally, or run `npx reylo` inside a JavaScript project:

**Homebrew**:

```bash
brew install reylosql/tap/reylo
```

**npm**:

```bash
npm install --global reylo
```

**curl**:

```bash
curl -fsSL https://reylo.dev/install.sh | sh
```

**PowerShell**:

```powershell
irm https://reylo.dev/install.ps1 | iex
```

**Scoop**:

```bash
scoop bucket add reylo https://github.com/reylosql/scoop-bucket
scoop install reylo
```

**Docker**:

```bash
docker run --rm -v "$PWD:/work" ghcr.io/reylosql/reylo migrate status
```

To pin a version, name it in mise's `mise.toml`. Every developer and CI job then installs it with `mise install`:

`mise.toml`:

```toml
[tools]
reylo = "0.12.0"
```

The scripts take `REYLO_VERSION=0.12.0`. The image takes a tag, as `ghcr.io/reylosql/reylo:0.12.0`.

Each command reads the database your project names, as the type check does:

```terminal
Usage: reylo <command> [flags]

Commands:
  analyze <paths>          Print the types Reylo infers for each statement
    --sql <statement>      Analyze this statement instead of files
    --url <url>            Use this database instead of the project's
    --format <format>      json (the default), yaml or typescript
  lint <paths>             Check statements for errors and missing indexes
    --watch                Check again on each save
    --url <url>            Use this database instead of the project's
  generate [paths]         Run the generators .reylo.yaml configures, or a
                           command after --
    -g, --generator <name> Run this one of them; repeat for more
    -- <command>           Run this command as a generator without .reylo.yaml
    --url <url>            Use this database instead of the project's
  generate:typescript      Write queries into one TypeScript module
    --out <file>           The .ts file to write
    --url <url>            Use this database instead of the project's
  lsp                      Serve the language server for .sql files
    --dialect <name>       The dialect of files whose project names no database
    --allow-url-command    Run a $(command) in direct_url
  migrate <command>        Write, check and run migrations
  db <command>             Push, reset, wipe or print a development database
  run <sql>                Run SQL as written, recording nothing
    --file <path>          Run a file's SQL too, after the text
    --url <url>            Use this database instead of the project's
    --format <format>      table, json or jsonl
  play                     Serve the playground on this machine
    --port <n>             The port, 4983 by default
    --no-open              Leave the browser closed
  agent <command>          Browse bundled docs and agent skills offline

Flags:
  -h, --help               Print this help
  --version                Print the version
```

## `reylo analyze`

Prints what Reylo [infers](https://reylo.dev/docs/inference) for each statement ([details](https://reylo.dev/docs/reylo/cli#reylo-analyze)). Given this query:

`queries/get_user.sql`:

```sql
-- One user, by id.
select id, email, bio from users where id = :id
```

Analyze it:

```terminal
$ reylo analyze queries/get_user.sql
{
  "$schema": "https://reylo.dev/typedefs/preview.json",
  "dialect": { "name": "postgres", "version": "18.6" },
  "sql": "-- One user, by id.\nselect id, email, bio from users where id = $1\n",
  "kind": "select",
  "comment": "One user, by id.",
  "params": [
    { "name": "id", "type": { "kind": "integer", "bits": 64, "label": "int8" } }
  ],
  "result": {
    "kind": "table",
    "cardinality": "at_most_one",
    "columns": [
      {
        "name": "id",
        "type": { "kind": "integer", "bits": 64, "label": "int8" }
      },
      {
        "name": "email",
        "type": {
          "kind": "string",
          "code_points": [[1, 1114111]],
          "size": { "max": 255 },
          "label": "varchar"
        }
      },
      {
        "name": "bio",
        "type": {
          "kind": "string",
          "code_points": [[1, 1114111]],
          "label": "text"
        },
        "nullable": true,
        "comment": "Shown on the profile page"
      }
    ]
  },
  "capabilities": { "tables": { "public.users": "read" } },
  "diagnostics": []
}
```

Each field of the result:

| Field | What it holds |
| --- | --- |
| `file` | The file the statement came from, when the command reads several |
| `$schema` | The format's version, as the URL of its JSON Schema |
| `dialect` | The database, and its server's version |
| `sql` | The statement as the database runs it, with the database's own placeholders |
| `kind` | What the statement does: `select`, `insert`, `update`, `delete`, `merge`, or `other` |
| `comment` | The comment before the statement |
| `params` | Each parameter's name and [type](https://reylo.dev/docs/typedefs) |
| `result` | Each column's name and type, and the cardinality: how many rows the statement returns |
| `capabilities` | The tables the statement reads or writes |
| `diagnostics` | What the database reports where it refuses the statement |

Statement descriptors and value types follow [Reylo Type Defs](https://reylo.dev/docs/typedefs), and CLI stream rules are documented in [Protocol](https://reylo.dev/docs/protocol#reylo-analyze).

> **Preview.** [Reylo Type Defs](https://reylo.dev/docs/typedefs) and the [Protocol](https://reylo.dev/docs/protocol) are in preview until 1.0.0, so fields may still change.

Pass files, directories, or quoted globs. Use `-` for standard input, or `--sql` for one statement:

```sh
reylo analyze queries/get_user.sql
reylo analyze queries
reylo analyze 'queries/**/*.sql'
reylo analyze - < queries/get_user.sql
reylo analyze --sql 'select count(*) as n from users'
```

Directory searches skip `node_modules`, build folders, and hidden folders except `.server`. Git-ignored files are skipped unless you name the ignored directory itself.

Piped, each statement prints as one line of JSON:

```terminal
$ reylo analyze --sql 'select count(*) as n from users' | cat
{"$schema":"https://reylo.dev/typedefs/preview.json","dialect":{"name":"postgres","version":"18.6"},"sql":"select count(*) as n from users","kind":"select","params":[],"result":{"kind":"table","cardinality":"one","columns":[{"name":"n","type":{"kind":"integer","bits":64,"label":"int8"}}]},"capabilities":{"tables":{"public.users":"read"}},"diagnostics":[]}
```

With `--format typescript`, it prints the parameters and what `.run()` resolves to:

```terminal
$ reylo analyze queries/get_user.sql --format typescript
type Params = { id: number | bigint | string };
type Returns = {
  id: bigint;
  email: string;
  /** Shown on the profile page */
  bio: string | null;
} | null;
```

The `--format yaml` flag prints a YAML document per statement.

A statement the database refuses prints its error on stderr, and the command exits with 1:

```terminal
$ reylo analyze queries/broken.sql > /dev/null
queries/broken.sql:4:7: column u.emial does not exist (42703)
  where u.emial = :email
        ^^^^^^^
```

If Reylo cannot reach the database or read the input, it exits with 2.

Filters or joins with no serving index print a warning on stderr without changing stdout or the exit code:

```terminal
$ reylo analyze q > types.json
q/by_name.sql:1:16: warning: SQLite reads every row of users: no index serves its filter on name
  select id from users where name = :name
                 ^^^^^
```

## `reylo lint` (preview)

Checks every `.sql` statement against your dev database for errors and missing indexes ([details](https://reylo.dev/docs/reylo/cli#reylo-lint)). Nothing executes and no rows are needed:

```terminal
$ reylo lint queries
✓ queries/get_user.sql
queries/latest-posts.sql:5:3: column u.emial does not exist (42703)
    u.emial
    ^^^^^^^
queries/post.sql:3:25: operator does not exist: text = integer (42883)
  join users u on u.email = p.author_id
                          ^

✗ Errors in 2 of 3 statements
```

It also plans each statement with `EXPLAIN` to catch unindexed filters and joins on Postgres, MySQL, and SQLite:

```terminal
$ reylo lint q
q/calls_by_status.sql:1:20: Postgres reads every row of calls: no index serves its filter status = :status
  select id, at from calls where status = :status
                     ^^^^^
✓ q/recent_calls.sql
q/workspace_calls.sql:2:6: Postgres reads every row of workspaces: no index serves its filter name = :workspace
  from workspaces w
       ^^^^^^^^^^
✓ q/workspaces.sql

✗ Missing indexes: 2 of 4 statements read every row of a table
```

After adding indexes on `calls (status)` and `workspaces (name)`:

```terminal
$ reylo lint q
✓ q/calls_by_status.sql
✓ q/recent_calls.sql
✓ q/workspace_calls.sql
✓ q/workspaces.sql

✓ No errors or missing indexes in 4 statements
```

Pass `--watch` to check again when a `.sql` file is saved, added, or removed:

```terminal
$ reylo lint queries --watch
Watching queries (checks on save, Ctrl-C to stop)

06:39:15
✓ queries/get_user.sql
queries/latest-posts.sql:5:3: column u.emial does not exist (42703)
    u.emial
    ^^^^^^^
✓ queries/post.sql

✗ Errors in 1 of 3 statements

06:39:19
✓ queries/get_user.sql
✓ queries/latest-posts.sql
✓ queries/post.sql

✓ No errors or missing indexes in 3 statements
```

Between saves, `--watch` sends no database traffic, so idle serverless databases stay suspended. It reloads `.reylo.yaml` and `.env` on change and refuses to start under `CI`.

Pass files, directories, or quoted globs. Use `-` for standard input, and `--url` to target another database:

```sh
reylo lint q/calls_by_status.sql
reylo lint q
reylo lint 'q/**/*.sql'
reylo lint - < q/calls_by_status.sql
reylo lint q --watch
```

In CI, pair `reylo lint` with Reylo Migrate to apply pending migrations to a shadow database and lint against it:

```sh
reylo migrate deploy --dry-run -- reylo lint queries
```

The command exits with 0 when every statement is clean. It exits with 1 on an error, missing index, or locked table. Exit code 2 means the database or input cannot be read.

What `reylo lint` checks:

- **Errors.** Checks every statement against the database, including untyped parameters, using the same diagnostics as `reylo analyze`.
- **Filters and joins.** Reports unindexed filters and joins from `EXPLAIN`, including Postgres and SQLite expression filters like `lower(name) = :name`. Unfiltered reads and `order by` sorts aren't flagged, nor are `<>` and the preserved side of an outer join. An `and` passes if any term is indexed, while `or` needs every branch indexed.
- **Empty databases.** Postgres plans inside a rolled-back transaction with `enable_seqscan`, partition pruning, and custom plans off. Each candidate is then checked against `pg_catalog`. MySQL binds typed stand-in values and checks `information_schema.statistics`. SQLite reads `EXPLAIN` and `EXPLAIN QUERY PLAN` against its index pragmas.
- **Dialects.** Checks errors on every dialect. Index checks run on Postgres, MySQL, and SQLite. ClickHouse and SQL Server check errors only.
- **MySQL lookups.** MySQL plans with parameter values filled in. When an earlier key lookup finds no row, MySQL stops planning and skips joined tables after it.
- **SQLite triggers and foreign keys.** On SQLite, the check also covers tables read by triggers and foreign-key actions such as `on delete cascade`. Each finding names the scanned table and sits at the statement's first word when that table isn't named. Postgres and MySQL don't check triggers or foreign-key actions.
- **Locked tables.** Planning waits at most a second on a locked table. A statement whose table is locked is reported as an error, and `reylo lint` exits with 1.

Missing-index warnings also show in your editor hover without failing the type check. If a table is locked when it's planned, the hover omits the warning rather than wait more than a second.

## `reylo lsp`

Serves the language server [your editor](https://reylo.dev/docs/lsp) runs for `.sql` files:

```sh
reylo lsp
reylo lsp --dialect postgres
```

## `reylo migrate`

Write, check, and run your [migrations](https://reylo.dev/docs/migrate/cli):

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

Starts your migrations from an existing database ([details](https://reylo.dev/docs/migrate/cli#init)):

```sh
reylo migrate init
reylo migrate init --schema public --schema billing
```

### `new`

Writes the next migration from your change to `schema.sql` ([details](https://reylo.dev/docs/migrate/cli#new)):

```sh
reylo migrate new add_bio
reylo migrate new add_bio --drop users.bio
reylo migrate new add_bio --rename users.name=full_name
reylo migrate new add_bio --blocking
```

### `dev`

Applies pending migrations to your development database and writes the lock ([details](https://reylo.dev/docs/migrate/cli#dev)). It rewinds when needed, which may drop data:

```sh
reylo migrate dev
```

### `deploy`

Runs the lock's pending migrations with no shadow database ([details](https://reylo.dev/docs/migrate/cli#deploy)):

```sh
reylo migrate deploy
reylo migrate deploy --dry-run
reylo migrate deploy --dry-run -- reylo lint queries
```

On [Aurora DSQL](https://reylo.dev/docs/aurora-dsql#migrations), a `--url` with no password signs in with your AWS credentials:

```sh
reylo migrate deploy --url postgres://abc123.dsql.us-east-1.on.aws/postgres
```

### `status`

Checks that a database and your files are in step without changing anything ([details](https://reylo.dev/docs/migrate/cli#status)):

```sh
reylo migrate status
reylo migrate status --url $PROD_URL
```

### `lock`

Writes the lock from your database's history ([details](https://reylo.dev/docs/migrate/cli#lock)):

```sh
reylo migrate lock
```

### `release`

Frees an [Aurora DSQL](https://reylo.dev/docs/aurora-dsql#migrations) or [Turso Cloud](https://reylo.dev/docs/turso#migrations) database left held by an interrupted run ([details](https://reylo.dev/docs/migrate/cli#release)):

```sh
reylo migrate release --url $PROD_URL
```

### `history push`

Records your migrations as run on a database that already has their schema ([details](https://reylo.dev/docs/migrate/cli#history-push)):

```sh
reylo migrate history push --url $PROD_URL
```

### `history pull`

Writes your migration files from a database's history ([details](https://reylo.dev/docs/migrate/cli#history-pull)):

```sh
reylo migrate history pull --url $PROD_URL
```

## `reylo db`

Push `schema.sql` to a [development database](https://reylo.dev/docs/migrate/cli#push), reset it, wipe it, or read its schema:

```terminal
Usage: reylo db <command> [flags]

Commands:
  push                     Sync this database with schema.sql (may drop data)
    --drop <names>         Allow dropping these tables, columns or partitions
    --rename <old>=<new>   Mark a table or column as renamed
    --force                Allow every drop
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

Synchronizes your development database with `schema.sql` without writing a migration ([details](https://reylo.dev/docs/migrate/cli#push)):

```sh
reylo db push
reylo db push --watch
reylo db push --drop users.bio
reylo db push --force
```

### `reset`

Rebuilds your development database from your migrations ([details](https://reylo.dev/docs/migrate/cli#reset)):

```sh
reylo db reset
```

### `wipe`

Deletes every row while keeping the schema and migration history ([details](https://reylo.dev/docs/migrate/cli#wipe)):

```sh
reylo db wipe
```

### `introspect`

Prints your database's schema as SQL ([details](https://reylo.dev/docs/migrate/cli#introspect)):

```sh
reylo db introspect
reylo db introspect --schema app
```

## `reylo generate` (preview)

Runs generators configured under [`generators`](https://reylo.dev/docs/configuration#generators) in `.reylo.yaml`, or a command passed after `--` ([details](https://reylo.dev/docs/reylo/cli#reylo-generate)).

Run every configured generator, select generators with `-g`, scope `queries` with positional paths, or pass a generator command directly after `--` with no `.reylo.yaml` required:

```sh
reylo generate
reylo generate -g zod
reylo generate 'src/queries/**/*.sql' -g zod
reylo generate 'src/queries/**/*.sql' -- node scripts/gen-zod.ts
reylo generate --url "$STAGING_DATABASE_URL"
```

Each [custom generator](https://reylo.dev/docs/reylo/cli#custom-codegen) receives your schema and analyzed queries over the [JSON-RPC protocol](https://reylo.dev/docs/protocol#reylo-generate-protocol).

Run `reylo generate:typescript` to write every query into one [TypeScript file](https://reylo.dev/docs/typescript#codegen). It runs natively inside the standalone `reylo` binary (matching your project's installed `reylo` package version when run outside npm):

```terminal
$ reylo generate:typescript 'src/queries/**/*.sql' --out src/queries.ts
✓ Wrote src/queries.ts
```

## `reylo run`

Runs SQL on the database outside any migration's history ([details](https://reylo.dev/docs/reylo/cli#reylo-run)).

It runs the statements you pass as text, then each `--file`, in order:

```terminal
$ reylo run 'alter table users add column bio text'
✓ alter table users add column bio text
```

A statement that returns rows prints them, up to 50:

```terminal
$ reylo run 'select id, email, bio from users'
✓ select id, email, bio from users
  id  email              bio
  ──  ─────────────────  ───────────────────────
   1  ada@example.com    Wrote the first program
   2  grace@example.com  null
  Returned 2 rows
```

Pass `--format json` or `jsonl` to print every row, and nothing else, to stdout:

**json**:

```terminal
$ reylo run --format json 'select id, email, bio from users'
[
  { "id": "1", "email": "ada@example.com", "bio": "Wrote the first program" },
  { "id": "2", "email": "grace@example.com", "bio": null }
]
```

**jsonl**:

```terminal
$ reylo run --format jsonl 'select id, email, bio from users'
{"id":"1","email":"ada@example.com","bio":"Wrote the first program"}
{"id":"2","email":"grace@example.com","bio":null}
```

Each value is the database's own text, so numbers are strings and binary data is hex after `\x`, as Postgres writes it by default. A `NULL` is `null`.

On a SQLite file that isn't there, it refuses rather than make an empty database. It also refuses SQLite scripts with embedded NUL bytes or unbound parameters before running any inline SQL or `--file`. Write literal values or explicit `NULL` instead.

## `reylo play`

Serves the playground on this machine ([details](https://reylo.dev/docs/reylo/cli#reylo-play)).

Unlike builds, `reylo play` never falls back to cached statement types when the database is unreachable.

The page is a query editor. It shows Reylo's analysis of the query against your database at every keystroke, without running it. The `--no-open` flag leaves the browser closed, for a script or an agent. Either reads the same analysis as JSON:

```text
http://127.0.0.1:4983/?q=<sql>         the page, with a query in it
GET  /api/analyze?q=<sql>               a query's Params, Returns and diagnostics
POST /api/analyze  {"sql": "<sql>"}     the same
GET  /api/schema                        the tables, their columns, functions and types
```

## `reylo agent`

Reads bundled docs and agent skills offline for the installed `reylo` version ([details](https://reylo.dev/docs/reylo/cli#reylo-agent)).

List the bundled pages and skills, or print one as Markdown:

```sh
reylo agent docs                        # usage and table of contents
reylo agent docs --page /docs/postgres  # one page as Markdown
reylo agent skill                       # bundled skills and reference files
reylo agent skill reylo                 # one skill as Markdown
```
