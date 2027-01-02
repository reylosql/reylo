# Generators

> Generate typed modules from your .sql files, or write your own generator over your live schema and queries.

Reylo has a generator built in for each language:

| Language | Command |
| --- | --- |
| [TypeScript](https://reylo.dev/docs/typescript/codegen) | `reylo generate:typescript` |
| [Rust](https://reylo.dev/docs/rust#codegen) | `reylo generate:rust-sqlx` or `reylo generate:rust-tokio-postgres` |

## Custom generators

Write your own generator with `definePlugin()`. It gets your schema and analyzed queries:

`scripts/tables.ts`:

```ts
import { writeFileSync } from "node:fs";
import { definePlugin } from "reylo";

definePlugin(({ schema }) => {
  const names = schema.tables.map((table) => JSON.stringify(table.name));
  writeFileSync("src/tables.ts", `export type TableName = ${names.join(" | ") || "never"};\n`);
});
```

Run it with [`reylo run`](https://reylo.dev/docs/reylo/cli#reylo-run):

```sh
reylo run -- node scripts/tables.ts
```

The [Protocol](https://reylo.dev/docs/protocol) page lists every field. In any other language, read the same data from stdin, as JSON:

`scripts/tables.py`:

```py
import json, sys

analysis = json.load(sys.stdin)
for table in analysis["schema"]["tables"]:
    print(table["name"])
```

## Named scripts

To run several over one analysis, name them under [`scripts`](https://reylo.dev/docs/configuration#scripts) in `.reylo.yaml`:

`.reylo.yaml`:

```yaml
scripts:
  tables: [node, scripts/tables.ts]
  zod: [node, scripts/zod.ts, --out, src/zod.ts]
```

They run in the order you give:

```sh
reylo run tables zod
```

A built-in generator can be a script too:

`.reylo.yaml`:

```yaml
scripts:
  queries: [reylo, generate:typescript, src/queries, --out, src/queries.ts]
```

## Moving from `reylo generate`

The `reylo generate` command and the `generators` key are deprecated. Rename the key to `scripts`:

`.reylo.yaml`:

```yaml
scripts: # was generators
  zod: [node, scripts/zod.ts]
```

Then change the command:

| Before | Now |
| --- | --- |
| `reylo generate` | `reylo run zod tables`, naming each script |
| `reylo generate -g zod` | `reylo run zod` |
| `reylo generate -- node scripts/zod.ts` | `reylo run -- node scripts/zod.ts` |
| `reylo generate src/queries -g zod` | `reylo run src/queries -- node scripts/zod.ts` |

A run stops at the first script that fails, where `reylo generate` ran them all.

What changes in the generator itself:

- **With `defineGenerator()`:** nothing. It runs under both commands. If you switch to `definePlugin()`, print your files and warnings yourself.
- **With its own JSON-RPC code:** read the object that was in `params`, and print no reply.
