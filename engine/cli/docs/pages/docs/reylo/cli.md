# CLI

> Commands for analyzing and linting queries, generating code, running ad-hoc SQL, and starting the local playground, plus the programmatic analyze API.

Run these commands with `npx reylo`, or install the [`reylo` CLI](https://reylo.dev/docs/cli) globally. Each command reads the database your project names, as the type check does.

## `reylo analyze`

Prints what Reylo [infers](https://reylo.dev/docs/inference) for each statement. Given this query:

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
| `binds` | Parameter name for each `?` in `sql`, in text order; present only when a MySQL or SQLite parameter repeats |
| `kind` | What the statement does: `select`, `insert`, `update`, `delete`, `merge`, or `other` |
| `comment` | The comment before the statement |
| `params` | Each parameter's name and [type](https://reylo.dev/docs/typedefs) |
| `result` | Each column's name and type, and the cardinality: how many rows the statement returns |
| `capabilities` | The tables the statement reads or writes |
| `diagnostics` | What the database reports where it refuses the statement |

Statement descriptors and value types follow [Reylo Type Defs](https://reylo.dev/docs/typedefs), and CLI stream rules are documented in [Protocol](https://reylo.dev/docs/protocol#reylo-analyze).

> **Preview.** [Reylo Type Defs](https://reylo.dev/docs/typedefs) and the [Protocol](https://reylo.dev/docs/protocol) are in preview until 1.0.0, so fields may still change.

Pass files, directories, or globs. Use `-` for standard input, or `--sql` for one statement:

```sh
reylo analyze queries/get_user.sql
reylo analyze queries
reylo analyze 'queries/**/*.sql'
reylo analyze - < queries/get_user.sql
reylo analyze --sql 'select count(*) as n from users'
```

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

### CLI piping

For lightweight scripts that only need queries, pipe `reylo analyze` into your command. When reading several files, each line is one JSON descriptor with `file` set:

```sh
reylo analyze 'queries/**/*.sql' | python3 scripts/codegen.py
```

### JavaScript API

Call `analyze()` from `reylo` in Node 24+ or Bun to inspect statements inside a script or build step:

```ts
import { analyze, type TypeDefs } from "reylo";

const desc: TypeDefs.StatementDescriptor = await analyze({
  sql: "select id, email, bio from users where id = :id",
});

if (desc.diagnostics.length > 0) {
  throw new Error(desc.diagnostics[0].message);
}

console.log(desc.sql);
console.log(desc.params);
console.log(desc.result.cardinality, desc.result.columns);
```

How `analyze()` behaves:

- **Configuration.** Reads `direct_url` from `.reylo.yaml` or `DATABASE_URL`, along with `allow_untyped_params`. Pass `url` to override it.
- **Live connections.** Calls with the same URL share one connection, and each call reads the current schema afresh.
- **Diagnostics.** A refused statement returns empty `result.columns` and reports errors in `diagnostics`. Each entry holds `message`, `start`, and `end`. Database errors also include `code`. The promise rejects only when Reylo cannot connect or analyze at all.
- **Bundle size.** Apps that never import `analyze()` bundle none of it.

## `reylo lint` (preview)

Checks every `.sql` statement against your dev database for errors and missing indexes. Nothing executes and no rows are needed:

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

How `reylo lint` checks your queries:

- **Errors.** Checks every statement against the database, including untyped parameters, using the same diagnostics as `reylo analyze`.
- **Filters and joins.** Reports unindexed filters and joins from `EXPLAIN`, including Postgres and SQLite expression filters like `lower(name) = :name`. Unfiltered reads and `order by` sorts aren't flagged, nor are `<>` and the preserved side of an outer join. An `and` passes if any term is indexed, while `or` needs every branch indexed.
- **Empty databases.** Postgres plans inside a rolled-back transaction with `enable_seqscan`, partition pruning, and custom plans off. Each candidate is then checked against `pg_catalog`. MySQL binds typed stand-in values and checks `information_schema.statistics`. SQLite reads `EXPLAIN` and `EXPLAIN QUERY PLAN` against its index pragmas.
- **Dialects.** Checks errors on every dialect. Index checks run on Postgres, MySQL, and SQLite. ClickHouse and SQL Server check errors only.
- **MySQL lookups.** MySQL plans with parameter values filled in. When an earlier key lookup finds no row, MySQL stops planning and skips joined tables after it.
- **SQLite triggers and foreign keys.** On SQLite, the check also covers tables read by triggers and foreign-key actions such as `on delete cascade`. Each finding names the scanned table and sits at the statement's first word when that table isn't named. Postgres and MySQL don't check triggers or foreign-key actions.
- **Locked tables.** Planning waits at most a second on a locked table. A statement whose table is locked is reported as an error, and `reylo lint` exits with 1.

Missing-index warnings also show in your editor hover without failing the type check. If a table is locked when it's planned, the hover omits the warning rather than wait more than a second.

## `reylo generate` (preview)

Runs generators configured under [`generators`](https://reylo.dev/docs/configuration#generators) in `.reylo.yaml`, or a command passed after `--`.

Run every configured generator, or select specific ones with `-g` / `--generator` (repeatable):

```sh
reylo generate
reylo generate -g zod
reylo generate -g zod -g models
```

To run a generator without `.reylo.yaml`, pass the command after `--` (using `DATABASE_URL` or `--url`):

```sh
reylo generate -- node scripts/gen-zod.ts
reylo generate 'src/queries/**/*.sql' -- python3 scripts/gen_models.py
reylo generate 'src/queries/**/*.sql' --url "$STAGING_DATABASE_URL" -- node scripts/gen-zod.ts
```

Pass `.sql` files, directories, or quoted globs as positional arguments to scope `params.queries`. The full `params.schema` is always sent, and `params.scoped` becomes `true`:

```sh
reylo generate 'src/queries/**/*.sql'
reylo generate src/queries/users -g zod
```

Pass `--url` with configured or ad-hoc generators to target another database:

```sh
reylo generate --url "$STAGING_DATABASE_URL"
```

How `reylo generate` runs custom generators:

- **Single pass.** Reylo runs each selected generator in order, by name. It analyzes your schema and queries once, when the first generator that isn't a built-in runs, and every later one shares that analysis.
- **Query discovery.** Auto-discovery and explicit paths skip `node_modules`, build folders, and git-ignored files. They also skip Reylo's `dir` folder so migrations aren't treated as queries, unless targeted directly. Projects with zero `.sql` files still run with `queries: []`.
- **Query errors.** Any diagnostic in a `.sql` file prints to stderr and exits 1, and no generator that needs the analysis runs. Built-ins still run, since each reads its own files.

Run `reylo generate:typescript` to write every query into one [TypeScript file](https://reylo.dev/docs/typescript#codegen). It runs natively inside the standalone `reylo` binary (matching your project's installed `reylo` package version when run outside npm):

```terminal
$ reylo generate:typescript 'src/queries/**/*.sql' --out src/queries.ts
✓ Wrote src/queries.ts
```

To run a built-in generator alongside your own, add it under `generators:`:

`.reylo.yaml`:

```yaml
generators:
  queries: [reylo, generate:typescript, src/queries, --out, src/queries.ts]
  zod: [node, scripts/gen-zod.ts, --out, src/zod.ts]
```

### Custom codegen

Build your own code generator in any language on top of Reylo's schema and query descriptors. Register a generator command under [`generators`](https://reylo.dev/docs/configuration#generators) in `.reylo.yaml`, passing any generator flags directly in the command list:

`.reylo.yaml`:

```yaml
generators:
  zod: [node, scripts/gen-zod.ts, --out, src/zod.ts]
```

In TypeScript or JavaScript, use `defineGenerator()` from `reylo/generator`. It reads stdin, writes the JSON-RPC reply, and routes `console.log()` calls to stderr:

`scripts/gen-zod.ts`:

```ts
import { writeFileSync } from "node:fs";
import { defineGenerator } from "reylo/generator";

const outFlag = process.argv.indexOf("--out");
const out = outFlag >= 0 ? process.argv[outFlag + 1]! : "src/generated.ts";

defineGenerator(({ schema, queries }) => {
  const header = `// ${schema.tables.length} tables, ${queries.length} queries\n`;
  const names = schema.tables.map((t) => JSON.stringify(t.name)).join(" | ");
  writeFileSync(out, `${header}export type TableName = ${names || "never"};\n`);
  return { files: [out] };
});
```

The `reylo/generator` entry point also exports `runGenerator()` for stream tests, all payload types, and Reylo Type Defs types.

### Generator protocol

Generators in any language speak one-shot NDJSON JSON-RPC 2.0 over stdio. Reylo writes one request line to stdin and closes stdin:

```jsonc
{"jsonrpc":"2.0","id":1,"method":"generate","params":{"version":"0.12.0","dialect":{"name":"postgres","version":"18.6"},"root":"/path/to/project","schema":{/* SchemaDescriptor */},"queries":[/* QueryEntry[] */]}}
```

Each request carries the full [`SchemaDescriptor`](https://reylo.dev/docs/protocol#schemadescriptor) and sorted [`QueryEntry`](https://reylo.dev/docs/protocol#queryentry-and-parameter-binding) payloads ([Protocol](https://reylo.dev/docs/protocol#reylo-generate-protocol)). Write your output files directly, then print one JSON-RPC response line on stdout:

```json
{"jsonrpc":"2.0","id":1,"result":{"files":["src/zod.ts"],"warnings":[]}}
```

Both `files` and `warnings` are optional, and `"result": null` is also valid. Return a JSON-RPC `error` object or exit non-zero to fail the run. Configured commands spawn in your project root, and ad-hoc `--` commands spawn in the current directory. Child processes inherit resolved `.env` values and forward stderr.

## `reylo lsp`

Serves the language server [your editor](https://reylo.dev/docs/lsp) runs for `.sql` files:

```sh
reylo lsp
reylo lsp --dialect postgres
```

## `reylo run`

Runs SQL on the database as written, outside any migration's history.

It runs the statements you pass as text, then each `--file`, in order:

```terminal
$ reylo run 'alter table users add column bio text'
✓ alter table users add column bio text
```

Pass `--url` to target another database. A statement that returns rows prints them, up to 50:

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

Serves the playground on this machine.

Unlike builds, `reylo play` never falls back to cached statement types when the database is unreachable.

The page is a query editor. It shows Reylo's analysis of the query against your database at every keystroke, without running it. Pass `--port` to change the default port 4983. Use `--no-open` to leave the browser closed for a script or an agent. Either reads the same analysis as JSON:

```text
http://127.0.0.1:4983/?q=<sql>         the page, with a query in it
GET  /api/analyze?q=<sql>               a query's Params, Returns and diagnostics
POST /api/analyze  {"sql": "<sql>"}     the same
GET  /api/schema                        the tables, their columns, functions and types
```

## `reylo agent`

Reads bundled docs and agent skills offline for the installed `reylo` version.

No network request is made. List the bundled docs, or pass `--list` or `--toc` for the table of contents alone:

```sh
reylo agent docs
reylo agent docs --list
```

Pass `--page` to print one page as Markdown, matching `reylo.dev/docs/*.md`:

```sh
reylo agent docs --page /docs/postgres
reylo agent docs --page migrate/usage
```

The `--page` flag also accepts `.md` paths and full `reylo.dev` URLs like `https://reylo.dev/docs/postgres`. Any `#fragment` is stripped.

List the bundled skills and reference files, or pass `--list` or `--toc` for the list alone:

**default**:

```terminal
$ reylo agent skill
Usage: reylo agent skill [<name> | --list | --toc]

Print bundled agent skills and references offline (e.g. reylo, reylo-migrate,
or reylo/references/running.md).

Flags:
  --list, --toc  Print only the available skills and references
  -h, --help     Print this help

Skills:
  reylo
    reylo/references/prisma.md
    reylo/references/running.md
    reylo/references/writing.md
  reylo-migrate
```

**--list**:

```terminal
$ reylo agent skill --list
Skills:
  reylo
    reylo/references/prisma.md
    reylo/references/running.md
    reylo/references/writing.md
  reylo-migrate
```

Pass a skill or reference path to print its full Markdown:

```sh
reylo agent skill reylo
reylo agent skill reylo-migrate
reylo agent skill reylo/references/running.md
```

The `reylo/` prefix is optional for references (`reylo agent skill references/running.md`).
