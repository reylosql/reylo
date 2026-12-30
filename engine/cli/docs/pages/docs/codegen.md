# Codegen

> Generate typed TypeScript or Rust query modules with reylo generate, or write custom code generators over Reylo's schema and query descriptors.

Run `reylo generate` to write typed query modules, or to run your own generators on your live schema:

```terminal
$ npx reylo generate:typescript 'src/queries/**/*.sql' --out src/queries.ts
✓ Wrote src/queries.ts
```

## TypeScript codegen

The built-in `typescript` generator writes every query into one TypeScript file. Each `.sql` file becomes an export named in camelCase:

```text
src/
  queries.ts          written by reylo generate
  queries/
    users/
      get_user.sql    getUser
    posts/
      list-posts.sql  listPosts
```

Import the generated queries directly from that file:

```ts
import postgres from "postgres";
import { reylo } from "reylo/adapters/postgres";
import { getUser } from "./queries.ts";

const db = reylo(postgres(process.env.DATABASE_URL!));
const user = await db.run(getUser, { id: 1 });
```

The generated file needs no TypeScript 7.1, content mapper, bundler plugin, or preload. Generate it again when you upgrade Reylo.

For Rust, run `reylo generate:rust-sqlx` to generate a single `sqlx` module ([Codegen](https://reylo.dev/docs/rust#codegen)):

```sh
reylo generate:rust-sqlx --out src/queries.rs
```

### Types

Each export's parameter and row types live on its namespace:

```ts
import { getUser } from "./queries.ts";

const params: getUser.Params = { id: 1 };
const user: getUser.Row | null = await db.run(getUser, params);
```

### Names

Two `.sql` files with the same camelCase export name fail, whatever folders they live in:

```terminal
$ npx reylo generate:typescript 'src/queries/**/*.sql' --out src/queries.ts
✗ src/queries/admin/get-user.sql and src/queries/users/get_user.sql are both the export getUser: rename one
```

### CI

Regenerate in CI against its database and fail if the committed file is out of date:

```sh
npx reylo generate:typescript 'src/queries/**/*.sql' --out src/queries.ts && git diff --exit-code
```

An edited query runs its old SQL until you regenerate the file.

## Configured and ad-hoc runs

Run every generator configured under [`generators`](https://reylo.dev/docs/configuration#generators) in `.reylo.yaml`, or select specific ones with `-g`:

```sh
reylo generate
reylo generate -g zod
reylo generate -g zod -g models
```

To run a generator without `.reylo.yaml`, pass its command after `--`:

```sh
reylo generate -- node scripts/gen-zod.ts
reylo generate 'src/queries/**/*.sql' -- python3 scripts/gen_models.py
reylo generate 'src/queries/**/*.sql' --url "$STAGING_DATABASE_URL" -- node scripts/gen-zod.ts
```

To send only some queries in `params.queries`, pass `.sql` files, directories, or quoted globs. Reylo still sends the full `params.schema`, and sets `params.scoped` to `true`:

```sh
reylo generate 'src/queries/**/*.sql'
reylo generate src/queries/users -g zod
```

How `reylo generate` runs generators:

- **Single pass.** Reylo analyzes your schema and queries once for all your custom generators. Generators run one at a time, in name order, or in the order of your `-g` flags.
- **Query discovery.** Reylo skips `node_modules`, build folders, git-ignored files, and its own `dir` folder, unless you name them directly. A project with no `.sql` files still runs, with `queries: []`.
- **Query errors.** Any diagnostic in a `.sql` file prints to stderr, and the command exits 1 without running your custom generators. An entry that runs a built-in command, like `reylo generate:typescript`, still runs.
- **An unreachable database.** The command exits 2. The built-in commands do too, unless `reylo/.cache/` has every query's types from an earlier run.

## Custom generators

Write a generator in any language, from Reylo's schema and query descriptors. Register its command under [`generators`](https://reylo.dev/docs/configuration#generators) in `.reylo.yaml`:

`.reylo.yaml`:

```yaml
generators:
  zod: [node, scripts/gen-zod.ts, --out, src/zod.ts]
```

In TypeScript or JavaScript, use `defineGenerator()` from `reylo/generator`. It reads stdin, writes the JSON-RPC reply, and sends `console.log()` calls to stderr:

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

The `reylo/generator` entry point also exports `runGenerator()` for stream tests, all payload types, and Reylo Type Defs types. If a script only needs queries, pipe [`reylo analyze`](https://reylo.dev/docs/reylo/cli#reylo-analyze) or call [`analyze()`](https://reylo.dev/docs/reylo/cli#javascript-api).

## Generator protocol

A generator in any language speaks JSON-RPC 2.0 over stdio, as NDJSON, one request per run. Reylo writes the request to stdin as one line, then closes stdin:

```jsonc
{"jsonrpc":"2.0","id":1,"method":"generate","params":{"version":"0.13.0","dialect":{"name":"postgres","version":"18.6"},"root":"/path/to/project","schema":{/* SchemaDescriptor */},"queries":[/* QueryEntry[] */]}}
```

The request holds the full [`SchemaDescriptor`](https://reylo.dev/docs/protocol#schemadescriptor), and a sorted list with a [`QueryEntry`](https://reylo.dev/docs/protocol#queryentry-and-parameter-binding) for each query ([Protocol](https://reylo.dev/docs/protocol#reylo-generate-protocol)). Write your output files yourself, then print one JSON-RPC response line on stdout:

```json
{"jsonrpc":"2.0","id":1,"result":{"files":["src/zod.ts"],"warnings":[]}}
```

Both `files` and `warnings` are optional, and a `null` result is valid. To fail the run, return a JSON-RPC error object or exit non-zero. Configured generators run in the project root, with your resolved environment variables. Their stderr is forwarded.
