# Codegen

> Generate typed TypeScript or Rust query modules with reylo generate, or write custom code generators over Reylo's schema and query descriptors.

Run `reylo generate` to emit typed query modules, or drive custom generators from your live schema:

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
import { getUser } from "./queries.ts";

const db = postgres(process.env.DATABASE_URL!);
const user = await getUser.run(db, { id: 1 });
```

The generated file needs no TypeScript 7.1, content mapper, bundler plugin, or preload. It includes only the drivers declared in your package or workspace, or listed in [`js.drivers`](https://reylo.dev/docs/configuration#jsdrivers). Generate it again when your drivers change.

For Rust, run `reylo generate:rust-sqlx` to generate a single `sqlx` module ([Codegen](https://reylo.dev/docs/rust#codegen)):

```sh
reylo generate:rust-sqlx --out src/queries.rs
```

### Types

Each export's parameter and row types live on its namespace:

```ts
import { getUser } from "./queries.ts";

const params: getUser.Params = { id: 1 };
const user: getUser.Row | null = await getUser.run(db, params);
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

Pass `.sql` files, directories, or quoted globs to scope `params.queries`. Reylo still sends the full `params.schema` and sets `params.scoped` to `true`:

```sh
reylo generate 'src/queries/**/*.sql'
reylo generate src/queries/users -g zod
```

How `reylo generate` runs generators:

- **Single pass.** Reylo analyzes your schema and queries once up front, then runs each selected generator sequentially by name.
- **Query discovery.** Auto-discovery and explicit paths skip `node_modules`, build folders, git-ignored files, and Reylo's `dir` folder unless targeted directly. Projects with zero `.sql` files still run with `queries: []`.
- **Query errors.** Any diagnostic in a `.sql` file prints to stderr and exits 1 before any generator runs.

## Custom generators

Build your own code generator in any language on top of Reylo's schema and query descriptors. Register a generator command under [`generators`](https://reylo.dev/docs/configuration#generators) in `.reylo.yaml`:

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

The `reylo/generator` entry point also exports `runGenerator()` for stream tests, all payload types, and Reylo Type Defs types. For lightweight scripts that only need queries, pipe [`reylo analyze`](https://reylo.dev/docs/reylo/cli#reylo-analyze) or call [`analyze()`](https://reylo.dev/docs/reylo/cli#javascript-api).

## Generator protocol

Generators in any language speak one-shot NDJSON JSON-RPC 2.0 over stdio. Reylo writes one request line to stdin and closes stdin:

```jsonc
{"jsonrpc":"2.0","id":1,"method":"generate","params":{"version":"0.12.0","dialect":{"name":"postgres","version":"18.6"},"root":"/path/to/project","schema":{/* SchemaDescriptor */},"queries":[/* QueryEntry[] */]}}
```

Each request carries the full [`SchemaDescriptor`](https://reylo.dev/docs/protocol#schemadescriptor) and sorted [`QueryEntry`](https://reylo.dev/docs/protocol#queryentry-and-parameter-binding) payloads ([Protocol](https://reylo.dev/docs/protocol#reylo-generate-protocol)). Write your output files directly, then print one JSON-RPC response line on stdout:

```json
{"jsonrpc":"2.0","id":1,"result":{"files":["src/zod.ts"],"warnings":[]}}
```

Both `files` and `warnings` are optional, and a `null` result is valid. Return a JSON-RPC error object or exit non-zero to fail the run. Configured generators run in the project root with your resolved environment variables and forwarded stderr.
