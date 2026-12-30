# Generators

> Run code generators over your live schema and queries with reylo generate, or write your own in any language.

Run code generators over your live schema and queries with `reylo generate`. Reylo has one built in for each language:

| Language | Command |
| --- | --- |
| [TypeScript](https://reylo.dev/docs/typescript/codegen) | `reylo generate:typescript` |
| [Rust](https://reylo.dev/docs/rust#codegen) | `reylo generate:rust-sqlx` |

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
{"jsonrpc":"2.0","id":1,"method":"generate","params":{"version":"0.13.0","dialect":{"name":"postgres","version":"18.6"},"root":"/path/to/project","schema":{/* SchemaDescriptor */},"queries":[/* QueryEntry[] */]}}
```

Each request carries the full [`SchemaDescriptor`](https://reylo.dev/docs/protocol#schemadescriptor) and sorted [`QueryEntry`](https://reylo.dev/docs/protocol#queryentry-and-parameter-binding) payloads ([Protocol](https://reylo.dev/docs/protocol#reylo-generate-protocol)). Write your output files directly, then print one JSON-RPC response line on stdout:

```json
{"jsonrpc":"2.0","id":1,"result":{"files":["src/zod.ts"],"warnings":[]}}
```

Both `files` and `warnings` are optional, and a `null` result is valid. Return a JSON-RPC error object or exit non-zero to fail the run. Configured generators run in the project root with your resolved environment variables and forwarded stderr.
