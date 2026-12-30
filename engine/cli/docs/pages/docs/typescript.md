# Usage with TypeScript

> Import .sql files into TypeScript with full type inference. A TypeScript 7.1 content mapper types each query from your live Postgres, MySQL, SQLite, ClickHouse, or SQL Server database.

Reylo imports `.sql` files as typed TypeScript modules via TypeScript 7.1 [content mappers](https://devblogs.microsoft.com/typescript/announcing-typescript-7-1/#content-mappers). Once set up, write plain SQL and import it directly:

`main.ts`:

```ts
import postgres from "postgres";
import getUser from "./get_user.sql";

const db = postgres(process.env.DATABASE_URL!);
const user = await getUser.run(db, { id: 1 });
//    ^? const user: {
//           id: Id<number, "public.users.id">;
//           name: string;
//           email: string | null;
//       } | null
```

`get_user.sql`:

```sql
select id, name, email from users where id = :id::int
```

## Setup

To install Reylo, you'll need:

- **TypeScript 7.1 or later** — install with `npm i -D typescript`
- **Node 24 or later**
- **A running dev database** — Reylo reads your current schema from it ([Database](https://reylo.dev/docs/typescript#database) points Reylo at it):
  - **Postgres** — 14 to 19, including Neon and [PGlite](https://pglite.dev/)
  - **MySQL** — 8.0.38 or later, including PlanetScale
  - **SQLite** — including Cloudflare D1 and Durable Objects, Turso and libSQL
  - **ClickHouse** — 25.11 or later, in preview
  - **SQL Server** — 2019 or later, and Azure SQL, in preview

A coding agent can set it up for you:

```text
Set up Reylo in this project. Reylo lets TypeScript import .sql files, with types inferred from the live database. Its docs are https://reylo.dev/docs, with a reference page for each database (https://reylo.dev/docs/postgres, https://reylo.dev/docs/mysql, https://reylo.dev/docs/sqlite, https://reylo.dev/docs/clickhouse, https://reylo.dev/docs/sqlserver) — fetch any page as Markdown with Accept: text/markdown, or read the index at https://reylo.dev/llms.txt. Each step below links its section.

Each setup has a complete, working example project to copy, whose README's "How Reylo is wired in" lists every line Reylo needs. Install from npm, since the examples link local builds: https://github.com/reylosql/reylo/tree/release/examples

1. Check the requirements and install Reylo, which brings its engine for the machine, and TypeScript 7.1 or later (npm install -D typescript): https://reylo.dev/docs/typescript#setup
2. Add { "package": "reylo" } to the contentMappers of tsconfig.json (in a monorepo, the base config every package extends, with reylo installed at the root too), and add a typecheck script that runs tsc --noEmit --runExternalCode (after next typegen on Next.js): https://reylo.dev/docs/typescript#typescript
3. Make .sql imports load wherever the project runs code, with Node's --import or the plugin for its runtime, bundler or framework: https://reylo.dev/docs/typescript#plugins
   The example for that setup shows it end to end (node, nub, bun, vite, nextjs, esbuild, rolldown, rollup, webpack, rspack, jest or cloudflare-workers): https://github.com/reylosql/reylo/tree/release/examples/<name>
   If the project runs on anything else, Reylo has no plugin for it yet: say so, and do not write one.
4. Point Reylo at the development database with DATABASE_URL, or with direct_url in .reylo.yaml: https://reylo.dev/docs/typescript#database
5. Set up the editor the project uses, or VS Code's settings when nothing in the project names an editor: https://reylo.dev/docs/typescript#editors
6. Write a first query and run it with the project's own driver: https://reylo.dev/docs/typescript/api and https://reylo.dev/docs/typescript/api#run
   For more queries, from nested JSON to bulk inserts, see https://reylo.dev/docs/typescript/inference
7. Run the typecheck script. The query's types come from the database; an error in a .sql file shows at its line and column.
8. Install Reylo's agent skill, which gives later sessions its rules for writing queries: npx skills add https://github.com/reylosql/reylo/tree/release --skill reylo
```

Follow these steps to get started.

### Install

Install Reylo, which brings its engine for your machine, and TypeScript 7.1:

```sh
npm install reylo
npm install -D typescript
```

### TypeScript

Add Reylo to `tsconfig.json`, for `.sql` files and for its project file, `.reylo.yaml` or `.reylo.yml`:

`tsconfig.json`:

```jsonc
{
  "compilerOptions": { /* ... */ },
  "contentMappers": [{ "package": "reylo" }]
}
```

When type-checking with `tsc`, you must pass the `--runExternalCode` flag. Update your type check scripts accordingly:

`package.json`:

```jsonc
{
  "scripts": {
    "typecheck": "tsc --noEmit --runExternalCode"
  }
}
```

In a monorepo, put `contentMappers` in the base config every package extends, and install `reylo` at the root too.

### Runtime / framework

While the Content Mapper API lets Reylo integrate with the TypeScript compiler, you also need to configure a corresponding plugin for your runtime or framework of choice. This plugin lets Reylo handle `.sql` imports in your application.

**Node**

Set `"type": "module"` in `package.json` so Node and `tsc` treat `.ts` files as ES modules:

`package.json`:

```jsonc
{
  "type": "module"
}
```

Then load Reylo's preload with `--import`:

```sh
node --env-file=.env --import reylo/register main.ts
```

See the complete working project in [`examples/node`](https://github.com/reylosql/reylo/tree/release/examples/node).

**Bun**

Add the preload to `bunfig.toml`, and under `[test]` for `bun test`:

`bunfig.toml`:

```toml
preload = ["reylo/register"]

[test]
preload = ["reylo/register"]
```

For Bun's bundler, use the esbuild plugin:

`build.ts`:

```ts
import reylo from "reylo/esbuild";

await Bun.build({
  entrypoints: ["main.ts"],
  target: "bun",
  plugins: [reylo()],
  outdir: "dist",
});
```

See the complete working project in [`examples/bun`](https://github.com/reylosql/reylo/tree/release/examples/bun).

**Nub**

Add the preload to `nub.jsonc`:

`nub.jsonc`:

```jsonc
{
  "preload": ["reylo/register"]
}
```

Nub refuses to add a name close to a popular package's, which takes in `reylo`. Allow it with this flag, from Nub 0.10 on, and add `-W` at a workspace's root:

```sh
nub add --allow-similar-name reylo
```

A `nub.jsonc` applies to every package below it, and the preload fails where Reylo isn't installed. Give a workspace package that installs on its own, without Reylo, a `nub.jsonc` of its own holding `{}`.

See the complete working project in [`examples/nub`](https://github.com/reylosql/reylo/tree/release/examples/nub).

**Vite / Rollup**

Add Reylo's plugin to your config:

`vite.config.ts`:

```ts
import { defineConfig } from "vite";
import reylo from "reylo/vite";

export default defineConfig({
  plugins: [reylo()],
});
```

`rollup.config.mjs`:

```js
import reylo from "reylo/rollup";

export default {
  // ...
  plugins: [reylo()],
};
```

`rolldown.config.ts`:

```ts
import { defineConfig } from "rolldown";
import reylo from "reylo/rolldown";

export default defineConfig({
  input: "main.ts",
  platform: "node",
  plugins: [reylo()],
});
```

Import `.sql` files from server code only, such as a `.server/` directory: Vite bundles a query wherever it is imported, the browser included. For Vitest, the Vite plugin is all you need. Rollup compiles TypeScript with `@rollup/plugin-sucrase`, since TypeScript 7 has no JavaScript API for `@rollup/plugin-typescript`. Give concurrent Rollup or Rolldown builds separate `reylo()` instances; sequential builds can reuse one. If Reylo cannot create watch signals, changes to missing project files or a rejected build may need another watched edit. A Rollup watch filter that excludes the retry signal can also delay a rejected build.

See the complete working project in [`examples/vite`](https://github.com/reylosql/reylo/tree/release/examples/vite), [`examples/rollup`](https://github.com/reylosql/reylo/tree/release/examples/rollup) and [`examples/rolldown`](https://github.com/reylosql/reylo/tree/release/examples/rolldown).

**Next.js**

Wrap your Next.js config with `withReylo`:

`next.config.ts`:

```ts
import type { NextConfig } from "next";
import { withReylo } from "reylo/next";

const nextConfig: NextConfig = {
  // ...
};

export default withReylo(nextConfig);
```

It works with Turbopack and webpack, and `next build` fails on a type error in a query or its caller. Keep project files and environment values unchanged during a build. Turbopack checks each SQL load separately; webpack cannot reject changes made during an `emit` hook.

To type-check without building, run `next typegen` first, which writes the route types:

`package.json`:

```json
{
  "scripts": {
    "typecheck": "next typegen && tsc --noEmit --runExternalCode"
  }
}
```

The Next.js wrapper runs the type check after compilation:

**How the build checks the types**

Next.js type-checks without `--runExternalCode`. So `withReylo` turns that check off and runs `tsc --noEmit --runExternalCode` itself, after the compile. Next.js still prints "Skipping validation of types" for its own check.

See the complete working project in [`examples/nextjs`](https://github.com/reylosql/reylo/tree/release/examples/nextjs).

**esbuild**

Add Reylo's plugin to your esbuild build:

`build.mjs`:

```js
import * as esbuild from "esbuild";
import reylo from "reylo/esbuild";

await esbuild.build({
  entryPoints: ["main.ts"],
  bundle: true,
  platform: "node",
  format: "esm",
  plugins: [reylo()],
  outfile: "dist/main.mjs",
});
```

Discard output from a failed build: esbuild can write files before reporting an error. If Reylo cannot create its retry signal, a rejected watch build may need another watched edit to restart.

If you bundle a CommonJS driver like `pg` or `mysql2` as ESM, provide `require` in a banner:

```js
// fixes: Dynamic require of "events" is not supported
banner: {
  js: 'import { createRequire } from "node:module"; const require = createRequire(import.meta.url);',
},
```

See the complete working project in [`examples/esbuild`](https://github.com/reylosql/reylo/tree/release/examples/esbuild).

**webpack**

Add Reylo's rule to your webpack config to load `.sql` files and bundle migrations for `migrate(client)`:

`webpack.config.mjs`:

```js
import { rule } from "reylo/webpack";

export default {
  // ...
  module: {
    rules: [rule()],
  },
};
```

Replace `{ test: /\.sql$/, use: "reylo/webpack" }` with `rule()`, since keeping both runs the loader twice and fails the build. If your config keeps `reylo` external, migrations load from `reylo/` at run time instead, so ship that directory. Write project files and environment values before bundling: changes during an `emit` hook can leave the output using an older SQL schema.

Compile TypeScript with `swc-loader` or `babel-loader`, since TypeScript 7 has no JavaScript API for `ts-loader`.

See the complete working project in [`examples/webpack`](https://github.com/reylosql/reylo/tree/release/examples/webpack).

**Rspack**

Add Reylo's webpack rule to your Rspack config to load `.sql` files and bundle migrations for `migrate(client)`:

`rspack.config.mjs`:

```js
import { rule } from "reylo/webpack";

export default {
  // ...
  module: {
    rules: [rule()],
  },
};
```

Replace `{ test: /\.sql$/, use: "reylo/webpack" }` with `rule()`, since keeping both runs the loader twice and fails the build. If your config keeps `reylo` external, migrations load from `reylo/` at run time instead, so ship that directory. Write project files and environment values before bundling: changes during an `emit` hook can leave the output using an older SQL schema.

See the complete working project in [`examples/rspack`](https://github.com/reylosql/reylo/tree/release/examples/rspack).

**Jest**

Add Reylo's transformer to your Jest config:

`jest.config.js`:

```js
export default {
  transform: { "\\.sql$": "reylo/jest" },
  extensionsToTreatAsEsm: [".sql"],
};
```

Run Jest with ES modules enabled and `.env` loaded:

```sh
# Jest needs --experimental-vm-modules for ESM and doesn't load .env
node --env-file-if-exists=.env --experimental-vm-modules node_modules/jest/bin/jest.js
```

See the complete working project in [`examples/jest`](https://github.com/reylosql/reylo/tree/release/examples/jest).

### Database

**Reylo requires a connection to a live dev database.** Reylo finds your dev database through the `DATABASE_URL` environment variable, and the URL's scheme tells it which database you use:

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
# or mssql://
DATABASE_URL=sqlserver://sa:secret@localhost:1433/app?trustServerCertificate=true
```

Reylo reads `.env.local` and `.env`. To override this, list the files in `.reylo.yaml`:

`.reylo.yaml`:

```yaml
# the default is [.env.local, .env]
env: [.env.development, .env]
```

To override `DATABASE_URL`, set `direct_url` in `.reylo.yaml`:

`.reylo.yaml`:

```yaml
direct_url: postgres://localhost:5432/app
```

You can interpolate other environment variables:

`.reylo.yaml`:

```yaml
direct_url: postgres://${DB_USER}@${DB_HOST}:5432/app
```

You can define fallbacks with `:-`, as in a shell:

`.reylo.yaml`:

```yaml
direct_url: postgres://${DB_USER:-postgres}@${DB_HOST:-localhost}:5432/app
```

You can also run a command with `$(…)`. This one makes a database for each git branch:

`.reylo.yaml`:

```yaml
direct_url: $(./scripts/branch-db.sh)
```

`scripts/branch-db.sh`:

```sh
#!/bin/sh
# a database per git branch, made the first time
db="app_$(git branch --show-current | tr -c 'a-zA-Z0-9\n' _)"
createdb "$db" 2>/dev/null
echo "postgres://localhost:5432/$db"
```

Reylo caches analyzed query types in `reylo/.cache/`, which carries its own `.gitignore` so git skips it. See [offline builds](https://reylo.dev/docs/deployment#offline-builds) for how builds fall back to that cache.

### Editor

Hover over a query to see its types and the associated SQL statement. If a filter or join has no [serving index](https://reylo.dev/docs/linting), the hover notes it without failing the type check.

Go-to-definition on a row property jumps to that column in the `.sql` file. Find references on a SQL column shows its TypeScript reads.

`get_user.sql`:

```sql
select id, nmae, email
from users
where id = :id::int
```

```text
Postgres: get_user.sql:1:12 - error reylo6: column "nmae" does not exist (42703)
MySQL: get_user.sql:1:1 - error reylo6: Unknown column 'nmae' in 'field list' (ER_BAD_FIELD_ERROR)
SQLite: get_user.sql:1:12 - error reylo6: no such column: nmae
SQL Server: get_user.sql:1:1 - error reylo6: Invalid column name 'nmae'.
```

`main.ts`:

```ts
import getUser from "./get_user.sql";
import listPosts from "./list_posts.sql";

const user = await getUser.run(db, { id: "1" });

const posts = await listPosts.run(db);
for (const post of posts) console.log(post.body);
```

`list_posts.sql`:

```sql
select id, title
from posts
order by id
```

**Terminal**:

```ansi
$ tsc --noEmit --runExternalCode
get_user.sql:1:12 - error reylo6: column "nmae" does not exist (42703)

1 select id, nmae, email
             ~~~~

Found 1 error in get_user.sql:1
```

While the database refuses a `.sql` file, `tsc` types that query as `any`, so fix the SQL first.

Set up your editor:

**VS Code**

1. Install the **TypeScript 7** extension (`TypeScriptTeam.native-preview`).
2. Point it at the project's TypeScript: the extension's own copy is TypeScript 7.0, which has no content mappers.

   `.vscode/settings.json`:

   ```json
   {
     "js/ts.experimental.useTsgo": true,
     "js/ts.tsdk.path": "./node_modules/typescript"
   }
   ```

3. Trust the workspace and click **Allow** when prompted to use the workspace's TypeScript. Content mappers run in trusted workspaces only. If you dismiss the prompt, reopen it from the status bar bell or run **Developer: Reload Window**.

Keep `DATABASE_URL` in `.env`: the editor doesn't see your shell's environment.

**Cursor**

1. Install the **TypeScript 7** extension (`TypeScriptTeam.native-preview`).
2. Point it at the project's TypeScript: the extension's own copy is TypeScript 7.0, which has no content mappers.

   `.vscode/settings.json`:

   ```json
   {
     "js/ts.experimental.useTsgo": true,
     "js/ts.tsdk.path": "./node_modules/typescript"
   }
   ```

3. Trust the workspace and click **Allow** when prompted to use the workspace's TypeScript. Content mappers run in trusted workspaces only. If you dismiss the prompt, reopen it from the status bar bell or run **Developer: Reload Window**.

Keep `DATABASE_URL` in `.env`: the editor doesn't see your shell's environment.

**Zed**

1. Install the **TypeScript Language Server** extension by Zed Industries (search for "tsgo").
2. Point it at the project's TypeScript, with content mappers on:

   `.zed/settings.json`:

   ```jsonc
   {
     "languages": {
       "TypeScript": {
         "language_servers": [
           "typescript-ls",
           "!vtsls",
           "!typescript-language-server",
           "..."
         ]
       },
       "TSX": {
         "language_servers": [
           "typescript-ls",
           "!vtsls",
           "!typescript-language-server",
           "..."
         ]
       }
     },
     "lsp": {
       "typescript-ls": {
         // the extension's own download is TypeScript 7.0, which has no content mappers
         "binary": {
           "path": "node_modules/typescript/bin/tsc",
           "arguments": ["--lsp", "--stdio"]
         },
         "initialization_options": { "runExternalCode": true }
       }
     }
   }
   ```

3. Trust the folder. In restricted mode, Zed starts no language server.

Zed doesn't send `.sql` files to the language server, so an error inside one shows only in the type check.

### Skill

Install Reylo's agent skill, which gives your coding agent Reylo's rules for writing and running queries in every session:

```sh
npx skills add https://github.com/reylosql/reylo/tree/release --skill reylo
```

## Reference

Browse the rest of the TypeScript reference:

  - **[API](https://reylo.dev/docs/typescript/api)**: Drivers, transactions, cancellation, streaming, synchronous runs, typed errors, batches, and live queries.
  - **[Primitives](https://reylo.dev/docs/typescript/primitives)**: SQL type mappings across Postgres, MySQL, SQLite, ClickHouse, and SQL Server.
  - **[Inference](https://reylo.dev/docs/typescript/inference)**: Nullability, cardinality, nested JSON shapes, and typed parameters from named binds to structured rows.
  - **[Dynamic queries](https://reylo.dev/docs/typescript/dynamic-queries)** (preview): Composable runtime filters, sorting, pagination, and row counts over imported SQL.
  - **[Codegen](https://reylo.dev/docs/typescript/codegen)**: Every query in one generated TypeScript file, with no content mapper, bundler plugin, or TypeScript 7.1.
  - **[Observability](https://reylo.dev/docs/typescript/observability)**: Query tracing with Node.js diagnostics channels and Postgres schema drift events.
