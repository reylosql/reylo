# CLI

> Install the reylo CLI and run ad-hoc SQL, run your own scripts over your schema and queries, launch the local playground, analyze query descriptors, browse offline agent docs, and invoke linting, codegen, LSP, and migrations.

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

**mise**:

```bash
mise use -g reylo
```

**Docker**:

```bash
docker run --rm -v "$PWD:/work" ghcr.io/reylosql/reylo migrate status
```

To pin a release, set it in `mise.toml`, set `REYLO_VERSION` for the install scripts, or use a Docker image tag. For every flag, run `reylo --help` or `reylo <command> --help`.

## `reylo sql`

Runs SQL on your database as written, outside any migration history. It runs inline statements first, then each `--file`, in order:

```terminal
$ reylo sql 'alter table users add column bio text'
✓ alter table users add column bio text
```

Pass `--url` to target another database. It exits 1 when a statement fails, and 2 when it can't reach the database. If the connection drops partway, earlier statements may have run.

A statement that returns rows prints them, up to 50:

```terminal
$ reylo sql 'select id, email, bio from users'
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
$ reylo sql --format json 'select id, email, bio from users'
[
  { "id": "1", "email": "ada@example.com", "bio": "Wrote the first program" },
  { "id": "2", "email": "grace@example.com", "bio": null }
]
```

**jsonl**:

```terminal
$ reylo sql --format jsonl 'select id, email, bio from users'
{"id":"1","email":"ada@example.com","bio":"Wrote the first program"}
{"id":"2","email":"grace@example.com","bio":null}
```

Each value is the database's own text, so numbers are strings and binary data is hex after `\x`. A `NULL` is `null`.

If a SQLite file is missing, `reylo sql` refuses, and doesn't create an empty database. It also refuses a SQLite script with a NUL byte or an unbound parameter, before it runs any statement.

## `reylo run`

Runs your own scripts, such as a [code generator](https://reylo.dev/docs/codegen#custom-codegen) or [custom lint rules](https://reylo.dev/docs/linting#custom-lint-rules). Each one reads your schema and analyzed queries from stdin:

```sh
reylo run -- node scripts/lint.ts
```

Everything after `--` is the command, arguments included. Paths before it choose which queries the script gets:

```sh
reylo run src/billing -- node scripts/lint.ts --strict
```

Name scripts under [`scripts`](https://reylo.dev/docs/configuration#scripts) in `.reylo.yaml` to run several over one analysis:

`.reylo.yaml`:

```yaml
scripts:
  zod: [node, scripts/zod.ts]
  lint: [node, scripts/lint.ts]
```

They run in the order you give, and stop at the first that fails. Quote a script to pass it arguments:

```sh
reylo run zod lint
reylo run "zod --out src/zod.ts" lint
```

With no arguments, `reylo run` lists your scripts. It exits with the script's own code. Your queries are analyzed when your first script starts. If one has an error, Reylo prints it and exits 1 without starting the script. If it can't reach the database, it exits 2.

Between runs, each query's analysis is kept in `reylo/.cache/` until the query or your schema changes.

## `reylo play`

Serves a local query editor. It analyzes each query on your database as you type, without running it. If the database is unreachable, it doesn't fall back to `reylo/.cache/` the way a build does.

Pass `--port` to change the default port 4983, or `--no-open` for scripts and agents reading its JSON API:

```text
http://127.0.0.1:4983/?q=<sql>         the page, with a query in it
GET  /api/analyze?q=<sql>               a query's Params, Returns and diagnostics
POST /api/analyze  {"sql": "<sql>"}     the same
GET  /api/schema                        the tables, their columns, functions and types
```

## `reylo analyze`

Prints what Reylo [infers](https://reylo.dev/docs#inference) for each statement as structured JSON. Given this query:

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
  "dialect": { "name": "postgres", "version": "18.7" },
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
  "capabilities": {
    "tables": { "public.users": "read" },
    "reads": [
      {
        "table": "public.users",
        "conditions": [
          { "sql": "id = :id", "column": "id", "op": "=", "param": "id" }
        ]
      }
    ]
  },
  "diagnostics": []
}
```

Each field of the result:

| Field | What it holds |
| --- | --- |
| `file` | The file the statement came from, when reading several |
| `$schema` | The format's version, as the URL of its JSON Schema |
| `dialect` | The database, and its server's version |
| `sql` | The statement as the database runs it, with native placeholders |
| `binds` | Parameter name for each `?` in `sql`. Present only when a MySQL or SQLite parameter repeats |
| `kind` | What the statement does: `select`, `insert`, `update`, `delete`, `merge`, or `other` |
| `comment` | The comment before the statement |
| `params` | Each parameter's name and [type](https://reylo.dev/docs/typedefs) |
| `result` | Each column's name, type, and cardinality |
| `capabilities` | The tables the statement reads or writes |
| `diagnostics` | What the database reports when it refuses the statement |

Statement descriptors follow [Reylo Type Defs](https://reylo.dev/docs/typedefs), and stream rules are documented in [Protocol](https://reylo.dev/docs/protocol#reylo-analyze).

> **Preview.** [Reylo Type Defs](https://reylo.dev/docs/typedefs) is an internal draft, and the [Protocol](https://reylo.dev/docs/protocol) is in preview. Descriptor and output fields may change between releases.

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
{"$schema":"https://reylo.dev/typedefs/preview.json","dialect":{"name":"postgres","version":"18.7"},"sql":"select count(*) as n from users","kind":"select","params":[],"result":{"kind":"table","cardinality":"one","columns":[{"name":"n","type":{"kind":"integer","bits":64,"label":"int8"}}]},"capabilities":{"tables":{"public.users":"read"},"reads":[{"table":"public.users","conditions":[]}]},"diagnostics":[]}
```

With `--format typescript`, it prints the parameters and what `.run()` resolves to:

```terminal
$ reylo analyze queries/get_user.sql --format typescript
type Id<T, K extends string> = T & { readonly "~reylo:id"?: K };
type Params = { id: Id<number | bigint | string, "public.users.id"> };
type Returns = {
  id: Id<bigint, "public.users.id">;
  email: string;
  /** Shown on the profile page */
  bio: string | null;
} | null;
```

With `--format rust`, it prints the module [`reylo generate:rust-sqlx`](https://reylo.dev/docs/rust#codegen) writes.

The `--format yaml` flag prints a YAML document per statement.

A statement the database refuses prints its error on stderr, and the command exits with 1:

```terminal
$ reylo analyze queries/broken.sql > /dev/null
queries/broken.sql:4:7 - error: column u.emial does not exist (42703)

4 where u.emial = :email
        ~~~~~~~
```

If Reylo can't reach the database or read the input, it exits with 2.

Unindexed filters, joins, and foreign key checks print a warning on stderr without changing stdout or the exit code:

```terminal
$ reylo analyze q > types.json
q/by_name.sql:1:16 - warning: SQLite reads every row of users: no index serves its filter on name

1 select id from users where name = :name
                 ~~~~~
```

### CLI piping

If a script only needs queries, pipe `reylo analyze` into it. With several files, each line is one JSON descriptor with `file` set:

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
- **Diagnostics.** A refused statement returns empty `result.columns` and reports errors in `diagnostics`. Each entry holds `message`, `start`, and `end`, and the database's `code` if there is one. The promise rejects only when Reylo can't connect or analyze.
- **Bundle size.** Apps that never import `analyze()` bundle none of it.

## `reylo agent`

Reads the docs and agent skills bundled with your `reylo` version, offline.

List the docs, or pass `--list` or `--toc` for the table of contents alone:

```sh
reylo agent docs
reylo agent docs --list
```

Pass `--page` to print one page as Markdown, matching `reylo.dev/docs/*.md`:

```sh
reylo agent docs --page /docs/postgres
reylo agent docs --page migrate/usage
```

The `--page` flag also takes `.md` paths and full `reylo.dev` URLs, like `https://reylo.dev/docs/postgres`. It ignores any `#fragment`.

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

## More commands

The other commands have their own pages:

| Command | Purpose |
| --- | --- |
| [`reylo lsp`](https://reylo.dev/docs/lsp) | Language server for `.sql` files in VS Code, Zed, Neovim, and Helix |
| [`reylo lint`](https://reylo.dev/docs/linting) | Check queries for database errors and missing indexes, plus custom lint rules |
| [`reylo generate:typescript`](https://reylo.dev/docs/typescript/codegen) | Generate one typed TypeScript module from your queries |
| [`reylo generate:rust-sqlx`](https://reylo.dev/docs/rust#codegen) | Generate one typed Rust module from your queries |
| [`reylo migrate` & `reylo db`](https://reylo.dev/docs/migrate/cli) | Diff schemas, write and deploy migrations, and push or reset dev databases |
