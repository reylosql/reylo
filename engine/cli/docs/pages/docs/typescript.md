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
  - **Postgres** — 14 to 19, including Neon and PGlite
  - **MySQL** — 8.0.38 or later, including PlanetScale
  - **SQLite** — including Cloudflare D1 and Durable Objects, Turso and libSQL
  - **ClickHouse** — 25.11 or later, in preview
  - **SQL Server** — 2019 or later, and Azure SQL, in preview

A coding agent can set it up for you:

```text
Set up Reylo in this project. Reylo lets TypeScript import .sql files, with types inferred from the live database. Its docs are https://reylo.dev/docs, with a reference page for each database (https://reylo.dev/docs/postgres, https://reylo.dev/docs/mysql, https://reylo.dev/docs/sqlite, https://reylo.dev/docs/clickhouse, https://reylo.dev/docs/sqlserver) — fetch any page as Markdown with Accept: text/markdown, or read the index at https://reylo.dev/llms.txt. Each step below links its section.

Each setup has a complete, working example project to copy, whose README's "How Reylo is wired in" lists every line Reylo needs. Install from npm, since the examples link local builds: https://github.com/reylosql/reylo/tree/main/examples

1. Check the requirements and install Reylo, which brings its engine for the machine, and TypeScript 7.1 or later (npm install -D typescript): https://reylo.dev/docs/typescript#setup
2. Add { "package": "reylo" } to the contentMappers of tsconfig.json, and add a typecheck script that runs tsc --noEmit --runExternalCode (after next typegen on Next.js): https://reylo.dev/docs/typescript#typescript
3. Make .sql imports load wherever the project runs code, with Node's --import or the plugin for its runtime, bundler or framework: https://reylo.dev/docs/typescript#plugins
   The example for that setup shows it end to end (node, nub, bun, vite, nextjs, esbuild, rolldown, rollup, webpack, rspack, jest or cloudflare-workers): https://github.com/reylosql/reylo/tree/main/examples/<name>
   If the project runs on anything else, Reylo has no plugin for it yet: say so, and do not write one.
4. Point Reylo at the development database with DATABASE_URL, or with direct_url in .reylo.yaml: https://reylo.dev/docs/typescript#database
5. Set up the editor the project uses, or VS Code's settings when nothing in the project names an editor: https://reylo.dev/docs/typescript#editors
6. Write a first query and run it with the project's own driver: https://reylo.dev/docs/typescript#usage and https://reylo.dev/docs/typescript#run
   For more queries, from nested JSON to bulk inserts, see https://reylo.dev/docs#inference
7. Run the typecheck script. The query's types come from the database; an error in a .sql file shows at its line and column.
8. Install Reylo's agent skill, which gives later sessions its rules for writing queries: npx skills add reylosql/reylo --skill reylo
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

See the complete working project in [`examples/node`](https://github.com/reylosql/reylo/tree/main/examples/node).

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

See the complete working project in [`examples/bun`](https://github.com/reylosql/reylo/tree/main/examples/bun).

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

See the complete working project in [`examples/nub`](https://github.com/reylosql/reylo/tree/main/examples/nub).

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

See the complete working project in [`examples/vite`](https://github.com/reylosql/reylo/tree/main/examples/vite), [`examples/rollup`](https://github.com/reylosql/reylo/tree/main/examples/rollup) and [`examples/rolldown`](https://github.com/reylosql/reylo/tree/main/examples/rolldown).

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

See the complete working project in [`examples/nextjs`](https://github.com/reylosql/reylo/tree/main/examples/nextjs).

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

See the complete working project in [`examples/esbuild`](https://github.com/reylosql/reylo/tree/main/examples/esbuild).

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

See the complete working project in [`examples/webpack`](https://github.com/reylosql/reylo/tree/main/examples/webpack).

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

See the complete working project in [`examples/rspack`](https://github.com/reylosql/reylo/tree/main/examples/rspack).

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

See the complete working project in [`examples/jest`](https://github.com/reylosql/reylo/tree/main/examples/jest).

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
npx skills add reylosql/reylo --skill reylo
```

## Usage

Write a query in a `.sql` file, import it, and run it with your database driver. The query is your database's own SQL: any function, operator or syntax it supports works.

`main.ts`:

```ts
import postgres from "postgres";
import getUser from "./get_user.sql";

const db = postgres(process.env.DATABASE_URL!);
const user = await getUser.run(db, { id: 1 });
```

`get_user.sql`:

```sql
select id, name, email from users where id = :id::int
```

Pass your database client as the first argument of `.run()`. It takes a pool, a client, a connection or a [transaction](https://reylo.dev/docs/typescript#run) from any [supported driver](https://reylo.dev/docs/typescript#run).

### `.sql`

To get the compiled query, with your database's own placeholders:

```ts
import getUser from "./get_user.sql";

getUser.sql; // "select id, name, email from users where id = $1::int"
```

To get the file's contents as written, before Reylo compiles its [parameters](https://reylo.dev/docs/typescript#named-parameters), use `.raw`. Its path in your project is `.source`, for your [logs and traces](https://reylo.dev/docs/typescript#observability).

### `.run()`

To run a query, pass your database client and the query's parameters to `.run()`:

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

The example above is showing usage with the postgres.js driver, but the `.run()` method accepts connections from all major drivers across the supported dialects. When the database refuses a query, `.run()` throws the driver's error unchanged; [`.try()`](https://reylo.dev/docs/typescript#try) returns `{ error }` with uniform fields.

#### Postgres

**pg**:

```ts
import pg from "pg";
import getUser from "./get_user.sql";

const db = new pg.Pool({ connectionString: process.env.DATABASE_URL! });

const user = await getUser.run(db, { id: 1 });
```

`postgres.js`:

```ts
import postgres from "postgres";
import getUser from "./get_user.sql";

const db = postgres(process.env.DATABASE_URL!);

const user = await getUser.run(db, { id: 1 });
```

`Bun.sql`:

```ts
import { SQL } from "bun";
import getUser from "./get_user.sql";

const db = new SQL(process.env.DATABASE_URL!);

const user = await getUser.run(db, { id: 1 });
```

**PGlite**:

```ts
import { PGlite } from "@electric-sql/pglite";
import getUser from "./get_user.sql";

const db = new PGlite("./pgdata");

const user = await getUser.run(db, { id: 1 });
```

**Neon**:

```ts
import { neon } from "@neondatabase/serverless";
import getUser from "./get_user.sql";

// a query over HTTP
const db = neon(process.env.DATABASE_URL!);
const user = await getUser.run(db, { id: 1 });
```

**pg-promise**:

```ts
import pgPromise from "pg-promise";
import getUser from "./get_user.sql";

const pgp = pgPromise();
const db = pgp(process.env.DATABASE_URL!);

const user = await getUser.run(db, { id: 1 });
```

**Slonik**:

```ts
import { createPool } from "slonik";
import getUser from "./get_user.sql";

const db = await createPool(process.env.DATABASE_URL!);

const user = await getUser.run(db, { id: 1 });
```

**@vercel/postgres**:

```ts
// deprecated on npm; type-checked against Reylo, not run in its tests
import { sql } from "@vercel/postgres";
import getUser from "./get_user.sql";

const user = await getUser.run(sql, { id: 1 });
```

**Drizzle Postgres**:

```ts
import { Pool } from "drizzle-orm/postgres/client";
import getUser from "./get_user.sql";

const db = new Pool({ url: process.env.DATABASE_URL! });

const user = await getUser.run(db, { id: 1 });
```

**Drizzle**:

```ts
import { drizzle } from "drizzle-orm/node-postgres";
import getUser from "./get_user.sql";

const db = drizzle(process.env.DATABASE_URL!);

const user = await getUser.run(db, { id: 1 });
```

**Knex**:

```ts
import knex from "knex";
import getUser from "./get_user.sql";

const db = knex({ client: "pg", connection: process.env.DATABASE_URL! });

const user = await getUser.run(db, { id: 1 });
```

**Effect**:

```ts
import { Effect, Redacted } from "effect";
import { PgClient } from "@effect/sql-pg";
import { effect } from "reylo/effect";
import getUser from "./get_user.sql";

const db = PgClient.layer({ url: Redacted.make(process.env.DATABASE_URL!) });

const program = Effect.gen(function* () {
  const user = yield* effect(getUser, { id: 1 });
});

await Effect.runPromise(program.pipe(Effect.provide(db)));
```

#### MySQL

**mysql2**:

```ts
import mysql from "mysql2/promise";
import getUser from "./get_user.sql";

const db = mysql.createPool(process.env.DATABASE_URL!);

const user = await getUser.run(db, { id: 1 });
```

**mariadb**:

```ts
// mariadb takes only a mariadb:// URL, which Reylo reads as MySQL
import mariadb from "mariadb";
import getUser from "./get_user.sql";

const db = mariadb.createPool(process.env.DATABASE_URL!);

const user = await getUser.run(db, { id: 1 });
```

**PlanetScale**:

```ts
import { connect } from "@planetscale/database";
import getUser from "./get_user.sql";

const db = connect({ url: process.env.DATABASE_URL! });

const user = await getUser.run(db, { id: 1 });
```

`Bun.sql`:

```ts
import { SQL } from "bun";
import getUser from "./get_user.sql";

const db = new SQL(process.env.DATABASE_URL!);

const user = await getUser.run(db, { id: 1 });
```

**Drizzle**:

```ts
import { drizzle } from "drizzle-orm/mysql2";
import getUser from "./get_user.sql";

const db = drizzle(process.env.DATABASE_URL!);

const user = await getUser.run(db, { id: 1 });
```

**Knex**:

```ts
import knex from "knex";
import getUser from "./get_user.sql";

const db = knex({ client: "mysql2", connection: process.env.DATABASE_URL! });

const user = await getUser.run(db, { id: 1 });
```

**Effect**:

```ts
import { Effect, Redacted } from "effect";
import { MysqlClient } from "@effect/sql-mysql2";
import { effect } from "reylo/effect";
import getUser from "./get_user.sql";

const db = MysqlClient.layer({ url: Redacted.make(process.env.DATABASE_URL!) });

const program = Effect.gen(function* () {
  const user = yield* effect(getUser, { id: 1 });
});

await Effect.runPromise(program.pipe(Effect.provide(db)));
```

#### SQLite

**better-sqlite3**:

```ts
import Database from "better-sqlite3";
import getUser from "./get_user.sql";

const db = new Database("app.db");

const user = await getUser.run(db, { id: 1 });
```

**node:sqlite**:

```ts
import { DatabaseSync } from "node:sqlite";
import getUser from "./get_user.sql";

const db = new DatabaseSync("app.db");

const user = await getUser.run(db, { id: 1 });
```

**bun:sqlite**:

```ts
import { Database } from "bun:sqlite";
import getUser from "./get_user.sql";

const db = new Database("app.db");

const user = await getUser.run(db, { id: 1 });
```

`Bun.sql`:

```ts
import { SQL } from "bun";
import getUser from "./get_user.sql";

const db = new SQL({ adapter: "sqlite", filename: "app.db" });

const user = await getUser.run(db, { id: 1 });
```

**libSQL**:

```ts
import { createClient } from "@libsql/client";
import getUser from "./get_user.sql";

const db = createClient({ url: "file:app.db" });

const user = await getUser.run(db, { id: 1 });
```

**Turso engine**:

```ts
import { connect } from "@tursodatabase/database";
import getUser from "./get_user.sql";

const db = await connect("app.db");

const user = await getUser.run(db, { id: 1 });
```

**SQLite Wasm**:

```ts
import sqlite3InitModule from "@sqlite.org/sqlite-wasm";
import getUser from "./get_user.sql";

const sqlite3 = await sqlite3InitModule();
const db = new sqlite3.oo1.OpfsDb("/app.db");

const user = await getUser.run(db, { id: 1 });
```

**Cloudflare D1**:

```ts
import type { D1Database } from "@cloudflare/workers-types";
import getUser from "./get_user.sql";

export default {
  async fetch(request: Request, env: { DB: D1Database }) {
    const user = await getUser.run(env.DB, { id: 1 });
    return Response.json(user);
  },
};
```

**Durable Objects**:

```ts
import { DurableObject } from "cloudflare:workers";
import getUser from "./get_user.sql";

export class Board extends DurableObject {
  user(id: number) {
    return getUser.runSync(this.ctx.storage.sql, { id });
  }
}
```

**sqlite3**:

```ts
import { promisify } from "node:util";
import sqlite3 from "sqlite3";
import getUser from "./get_user.sql";

const db = new sqlite3.Database("app.db");

const user = await getUser.run(db, { id: 1 });
```

**sqlite**:

```ts
import { open } from "sqlite";
import sqlite3 from "sqlite3";
import getUser from "./get_user.sql";

const db = await open({ filename: "app.db", driver: sqlite3.Database });

const user = await getUser.run(db, { id: 1 });
```

**Drizzle**:

```ts
import { drizzle } from "drizzle-orm/better-sqlite3";
import getUser from "./get_user.sql";

const db = drizzle("app.db");

const user = await getUser.run(db, { id: 1 });
```

**Knex**:

```ts
import knex from "knex";
import getUser from "./get_user.sql";

const db = knex({ client: "better-sqlite3", connection: { filename: "app.db" } });

const user = await getUser.run(db, { id: 1 });
```

**Effect**:

```ts
import { Effect } from "effect";
import { SqliteClient } from "@effect/sql-sqlite-node";
import { effect } from "reylo/effect";
import getUser from "./get_user.sql";

const db = SqliteClient.layer({ filename: "app.db" });

const program = Effect.gen(function* () {
  const user = yield* effect(getUser, { id: 1 });
});

await Effect.runPromise(program.pipe(Effect.provide(db)));
```

#### ClickHouse

```ts
import { createClient } from "@clickhouse/client";
import createUser from "./create_user.sql";
import getUser from "./get_user.sql";

const db = createClient({ url: process.env.CLICKHOUSE_URL });

const user = await getUser.run(db, { id: 1 });

// ClickHouse has no transactions: each query is its own
await createUser.run(db, { id: 2, name: "Ada" });
```

The web client, `@clickhouse/client-web`, takes the same queries ([ClickHouse](https://reylo.dev/docs/clickhouse#client)).

#### SQL Server

**mssql**:

```ts
import sql from "mssql";
import getUser from "./get_user.sql";

const db = await new sql.ConnectionPool({
  server: "localhost",
  database: "app",
  user: "reylo",
  password: process.env.DB_PASSWORD,
  // decimals as their exact text (SQL Server page)
  options: { decimalAsString: true },
}).connect();

const user = await getUser.run(db, { id: 1 });
```

SQL Server support is in preview ([SQL Server](https://reylo.dev/docs/sqlserver#driver)).

#### Transactions

Pass a transaction's client to `.run()`, as you pass the client:

**Postgres**

**pg**:

```ts
import pg from "pg";
import createUser from "./create_user.sql";

const db = new pg.Pool({ connectionString: process.env.DATABASE_URL! });

// two inserts in one transaction: both land, or neither
const client = await db.connect();
try {
  await client.query("begin");
  await createUser.run(client, { name: "Ada" });
  await createUser.run(client, { name: "Grace" });
  await client.query("commit");
} catch (error) {
  await client.query("rollback");
  throw error;
} finally {
  client.release();
}
```

`postgres.js`:

```ts
import postgres from "postgres";
import createUser from "./create_user.sql";

const db = postgres(process.env.DATABASE_URL!);

// two inserts in one transaction: both land, or neither
await db.begin(async (tx) => {
  await createUser.run(tx, { name: "Ada" });
  await createUser.run(tx, { name: "Grace" });
});
```

`Bun.sql`:

```ts
import { SQL } from "bun";
import createUser from "./create_user.sql";

const db = new SQL(process.env.DATABASE_URL!);

// two inserts in one transaction: both land, or neither
await db.begin(async (tx) => {
  await createUser.run(tx, { name: "Ada" });
  await createUser.run(tx, { name: "Grace" });
});
```

**PGlite**:

```ts
import { PGlite } from "@electric-sql/pglite";
import createUser from "./create_user.sql";

const db = new PGlite("./pgdata");

// two inserts in one transaction: both land, or neither
await db.transaction(async (tx) => {
  await createUser.run(tx, { name: "Ada" });
  await createUser.run(tx, { name: "Grace" });
});
```

**Neon**:

```ts
import { Pool } from "@neondatabase/serverless";
import createUser from "./create_user.sql";

// a transaction takes a Pool, over a WebSocket: both inserts land, or neither
const pool = new Pool({ connectionString: process.env.DATABASE_URL! });
const client = await pool.connect();
try {
  await client.query("begin");
  await createUser.run(client, { name: "Ada" });
  await createUser.run(client, { name: "Grace" });
  await client.query("commit");
} catch (error) {
  await client.query("rollback");
  throw error;
} finally {
  client.release();
}
```

**pg-promise**:

```ts
import pgPromise from "pg-promise";
import createUser from "./create_user.sql";

const pgp = pgPromise();
const db = pgp(process.env.DATABASE_URL!);

// two inserts in one transaction: both land, or neither
await db.tx(async (tx) => {
  await createUser.run(tx, { name: "Ada" });
  await createUser.run(tx, { name: "Grace" });
});
```

**Slonik**:

```ts
import { createPool } from "slonik";
import createUser from "./create_user.sql";

const db = await createPool(process.env.DATABASE_URL!);

// two inserts in one transaction: both land, or neither
await db.transaction(async (tx) => {
  await createUser.run(tx, { name: "Ada" });
  await createUser.run(tx, { name: "Grace" });
});
```

**@vercel/postgres**:

```ts
// deprecated on npm; type-checked against Reylo, not run in its tests
import { sql } from "@vercel/postgres";
import createUser from "./create_user.sql";

// two inserts in one transaction: both land, or neither
const client = await sql.connect();
try {
  await client.query("begin");
  await createUser.run(client, { name: "Ada" });
  await createUser.run(client, { name: "Grace" });
  await client.query("commit");
} catch (error) {
  await client.query("rollback");
  throw error;
} finally {
  client.release();
}
```

**Drizzle Postgres**:

```ts
import { Pool } from "drizzle-orm/postgres/client";
import createUser from "./create_user.sql";

const db = new Pool({ url: process.env.DATABASE_URL! });

// two inserts in one transaction: both land, or neither
await db.transaction(async (tx) => {
  await createUser.run(tx, { name: "Ada" });
  await createUser.run(tx, { name: "Grace" });
});
```

**Drizzle**:

```ts
import { drizzle } from "drizzle-orm/node-postgres";
import createUser from "./create_user.sql";

const db = drizzle(process.env.DATABASE_URL!);

// two inserts in one transaction: both land, or neither
await db.transaction(async (tx) => {
  await createUser.run(tx, { name: "Ada" });
  await createUser.run(tx, { name: "Grace" });
});
```

**Knex**:

```ts
import knex from "knex";
import createUser from "./create_user.sql";

const db = knex({ client: "pg", connection: process.env.DATABASE_URL! });

// two inserts in one transaction: both land, or neither
await db.transaction(async (trx) => {
  await createUser.run(trx, { name: "Ada" });
  await createUser.run(trx, { name: "Grace" });
});
```

**Effect**:

```ts
import { Effect, Redacted } from "effect";
import { PgClient } from "@effect/sql-pg";
import { SqlClient } from "effect/sql";
import { effect } from "reylo/effect";
import createUser from "./create_user.sql";

const db = PgClient.layer({ url: Redacted.make(process.env.DATABASE_URL!) });

// two inserts in one transaction: both land, or neither
const program = Effect.gen(function* () {
  const sql = yield* SqlClient.SqlClient;
  yield* sql.withTransaction(
    Effect.gen(function* () {
      yield* effect(createUser, { name: "Ada" });
      yield* effect(createUser, { name: "Grace" });
    }),
  );
});

await Effect.runPromise(program.pipe(Effect.provide(db)));
```

**MySQL**

**mysql2**:

```ts
import mysql from "mysql2/promise";
import createUser from "./create_user.sql";

const db = mysql.createPool(process.env.DATABASE_URL!);

// two inserts in one transaction: both land, or neither
const conn = await db.getConnection();
try {
  await conn.beginTransaction();
  await createUser.run(conn, { name: "Ada" });
  await createUser.run(conn, { name: "Grace" });
  await conn.commit();
} catch (error) {
  await conn.rollback();
  throw error;
} finally {
  conn.release();
}
```

**mariadb**:

```ts
// mariadb takes only a mariadb:// URL, which Reylo reads as MySQL
import mariadb from "mariadb";
import createUser from "./create_user.sql";

const db = mariadb.createPool(process.env.DATABASE_URL!);

// two inserts in one transaction: both land, or neither
const conn = await db.getConnection();
try {
  await conn.beginTransaction();
  await createUser.run(conn, { name: "Ada" });
  await createUser.run(conn, { name: "Grace" });
  await conn.commit();
} catch (error) {
  await conn.rollback();
  throw error;
} finally {
  conn.release();
}
```

**PlanetScale**:

```ts
import { connect } from "@planetscale/database";
import createUser from "./create_user.sql";

const db = connect({ url: process.env.DATABASE_URL! });

// two inserts in one transaction: both land, or neither
await db.transaction(async (tx) => {
  await createUser.run(tx, { name: "Ada" });
  await createUser.run(tx, { name: "Grace" });
});
```

`Bun.sql`:

```ts
import { SQL } from "bun";
import createUser from "./create_user.sql";

const db = new SQL(process.env.DATABASE_URL!);

// two inserts in one transaction: both land, or neither
await db.begin(async (tx) => {
  await createUser.run(tx, { name: "Ada" });
  await createUser.run(tx, { name: "Grace" });
});
```

**Drizzle**:

```ts
import { drizzle } from "drizzle-orm/mysql2";
import createUser from "./create_user.sql";

const db = drizzle(process.env.DATABASE_URL!);

// two inserts in one transaction: both land, or neither
await db.transaction(async (tx) => {
  await createUser.run(tx, { name: "Ada" });
  await createUser.run(tx, { name: "Grace" });
});
```

**Knex**:

```ts
import knex from "knex";
import createUser from "./create_user.sql";

const db = knex({ client: "mysql2", connection: process.env.DATABASE_URL! });

// two inserts in one transaction: both land, or neither
await db.transaction(async (trx) => {
  await createUser.run(trx, { name: "Ada" });
  await createUser.run(trx, { name: "Grace" });
});
```

**Effect**:

```ts
import { Effect, Redacted } from "effect";
import { MysqlClient } from "@effect/sql-mysql2";
import { SqlClient } from "effect/sql";
import { effect } from "reylo/effect";
import createUser from "./create_user.sql";

const db = MysqlClient.layer({ url: Redacted.make(process.env.DATABASE_URL!) });

// two inserts in one transaction: both land, or neither
const program = Effect.gen(function* () {
  const sql = yield* SqlClient.SqlClient;
  yield* sql.withTransaction(
    Effect.gen(function* () {
      yield* effect(createUser, { name: "Ada" });
      yield* effect(createUser, { name: "Grace" });
    }),
  );
});

await Effect.runPromise(program.pipe(Effect.provide(db)));
```

**SQLite**

**better-sqlite3**:

```ts
import Database from "better-sqlite3";
import createUser from "./create_user.sql";

const db = new Database("app.db");

// two inserts in one transaction: both land, or neither
// the function must not await, so it runs .runSync()
db.transaction(() => {
  createUser.runSync(db, { name: "Ada" });
  createUser.runSync(db, { name: "Grace" });
})();
```

**node:sqlite**:

```ts
import { DatabaseSync } from "node:sqlite";
import createUser from "./create_user.sql";

const db = new DatabaseSync("app.db");

// two inserts in one transaction: both land, or neither
db.exec("begin");
try {
  createUser.runSync(db, { name: "Ada" });
  createUser.runSync(db, { name: "Grace" });
  db.exec("commit");
} catch (error) {
  db.exec("rollback");
  throw error;
}
```

**bun:sqlite**:

```ts
import { Database } from "bun:sqlite";
import createUser from "./create_user.sql";

const db = new Database("app.db");

// two inserts in one transaction: both land, or neither
// the function must not await, so it runs .runSync()
db.transaction(() => {
  createUser.runSync(db, { name: "Ada" });
  createUser.runSync(db, { name: "Grace" });
})();
```

`Bun.sql`:

```ts
import { SQL } from "bun";
import createUser from "./create_user.sql";

const db = new SQL({ adapter: "sqlite", filename: "app.db" });

// two inserts in one transaction: both land, or neither
await db.begin(async (tx) => {
  await createUser.run(tx, { name: "Ada" });
  await createUser.run(tx, { name: "Grace" });
});
```

**libSQL**:

```ts
import { createClient } from "@libsql/client";
import createUser from "./create_user.sql";

const db = createClient({ url: "file:app.db" });

// two inserts in one transaction: both land, or neither
const tx = await db.transaction("write");
try {
  await createUser.run(tx, { name: "Ada" });
  await createUser.run(tx, { name: "Grace" });
  await tx.commit();
} finally {
  tx.close();
}
```

**Turso engine**:

```ts
import { connect } from "@tursodatabase/database";
import createUser from "./create_user.sql";

const db = await connect("app.db");

// two inserts in one transaction: both land, or neither
await db.transactionAsync(async (tx) => {
  await createUser.run(tx, { name: "Ada" });
  await createUser.run(tx, { name: "Grace" });
})();
```

**SQLite Wasm**:

```ts
import sqlite3InitModule from "@sqlite.org/sqlite-wasm";
import createUser from "./create_user.sql";

const sqlite3 = await sqlite3InitModule();
const db = new sqlite3.oo1.OpfsDb("/app.db");

// two inserts in one transaction: both land, or neither
// the function must not await, so it runs .runSync()
db.transaction(() => {
  createUser.runSync(db, { name: "Ada" });
  createUser.runSync(db, { name: "Grace" });
});
```

**Durable Objects**:

```ts
import { DurableObject } from "cloudflare:workers";
import createUser from "./create_user.sql";

export class Board extends DurableObject {
  // two inserts in one transaction: both land, or neither
  addPair() {
    const sql = this.ctx.storage.sql;
    this.ctx.storage.transactionSync(() => {
      createUser.runSync(sql, { name: "Ada" });
      createUser.runSync(sql, { name: "Grace" });
    });
  }
}
```

**sqlite3**:

```ts
import { promisify } from "node:util";
import sqlite3 from "sqlite3";
import createUser from "./create_user.sql";

const db = new sqlite3.Database("app.db");

// two inserts in one transaction: both land, or neither
const exec = promisify(db.exec.bind(db));
await exec("begin");
try {
  await createUser.run(db, { name: "Ada" });
  await createUser.run(db, { name: "Grace" });
  await exec("commit");
} catch (error) {
  await exec("rollback");
  throw error;
}
```

**sqlite**:

```ts
import { open } from "sqlite";
import sqlite3 from "sqlite3";
import createUser from "./create_user.sql";

const db = await open({ filename: "app.db", driver: sqlite3.Database });

// two inserts in one transaction: both land, or neither
await db.exec("begin");
try {
  await createUser.run(db, { name: "Ada" });
  await createUser.run(db, { name: "Grace" });
  await db.exec("commit");
} catch (error) {
  await db.exec("rollback");
  throw error;
}
```

**Drizzle**:

```ts
import { drizzle } from "drizzle-orm/better-sqlite3";
import createUser from "./create_user.sql";

const db = drizzle("app.db");

// two inserts in one transaction: both land, or neither
db.transaction((tx) => {
  createUser.runSync(tx, { name: "Ada" });
  createUser.runSync(tx, { name: "Grace" });
});
```

**Knex**:

```ts
import knex from "knex";
import createUser from "./create_user.sql";

const db = knex({ client: "better-sqlite3", connection: { filename: "app.db" } });

// two inserts in one transaction: both land, or neither
await db.transaction(async (trx) => {
  await createUser.run(trx, { name: "Ada" });
  await createUser.run(trx, { name: "Grace" });
});
```

**Effect**:

```ts
import { Effect } from "effect";
import { SqliteClient } from "@effect/sql-sqlite-node";
import { SqlClient } from "effect/sql";
import { effect } from "reylo/effect";
import createUser from "./create_user.sql";

const db = SqliteClient.layer({ filename: "app.db" });

// two inserts in one transaction: both land, or neither
const program = Effect.gen(function* () {
  const sql = yield* SqlClient.SqlClient;
  yield* sql.withTransaction(
    Effect.gen(function* () {
      yield* effect(createUser, { name: "Ada" });
      yield* effect(createUser, { name: "Grace" });
    }),
  );
});

await Effect.runPromise(program.pipe(Effect.provide(db)));
```

**SQL Server**

**mssql**:

```ts
import sql from "mssql";
import createUser from "./create_user.sql";

const db = await new sql.ConnectionPool({
  server: "localhost",
  database: "app",
  user: "reylo",
  password: process.env.DB_PASSWORD,
  // decimals as their exact text (SQL Server page)
  options: { decimalAsString: true },
}).connect();

// two inserts in one transaction: both land, or neither
const tx = new sql.Transaction(db);
await tx.begin();
try {
  await createUser.run(tx, { name: "Ada", email: "ada@example.com" });
  await createUser.run(tx, { name: "Grace", email: "grace@example.com" });
} catch (error) {
  // SQL Server may have rolled it back already
  await tx.rollback().catch(() => {});
  throw error;
}
await tx.commit();
```

On Postgres, an error aborts its transaction. Pass `{ savepoint: true }` to run a query in a savepoint instead. When the query fails, Reylo rolls back to the savepoint and the transaction carries on:

```ts
import postgres from "postgres";
import createUser from "./create_user.sql";

const db = postgres(process.env.DATABASE_URL!);

await db.begin(async (tx) => {
  const ada = await createUser.try(tx, { name: "Ada" }, { savepoint: true });
  await createUser.run(tx, { name: "Grace" }); // runs even when Ada's insert failed
});
```

It takes a transaction's client: a pool is refused.

#### Cancellation (preview)

Pass `{ signal }` as the third argument to `.run()` or `.try()` to cancel a query or set a timeout:

```ts
import getUser from "./get_user.sql";
import listPosts from "./list_posts.sql";

const controller = new AbortController();
const user = await getUser.run(db, { id: 1 }, { signal: controller.signal });

// a query with no parameters takes {} (or undefined) before the options
const posts = await listPosts.run(db, {}, { signal: AbortSignal.timeout(5000) });
```

How cancellation behaves:

- If the signal is already aborted, `.run()` rejects with `signal.reason` without contacting the database.
- Mid-statement cancellation depends on your driver. See the driver notes for [Postgres](https://reylo.dev/docs/postgres#drivers), [MySQL](https://reylo.dev/docs/mysql#drivers), [SQLite](https://reylo.dev/docs/sqlite#drivers), [ClickHouse](https://reylo.dev/docs/clickhouse#client) and [SQL Server](https://reylo.dev/docs/sqlserver#driver).
- A cancelled call rejects with `signal.reason` and removes its listener, so one signal can serve many calls. Inside a transaction, a cancelled query fails the transaction like any error.
- You can't pass a signal to `.runSync()`, `.trySync()` or `.bindClient()`. Passing a bare `AbortSignal`, an unknown option or `signal` inside the parameters object rejects with a `TypeError`.

### `stream()`

To stream rows from a Postgres cursor, install `pg-cursor` alongside `pg`:

```ts
import pg from "pg";
import { stream } from "reylo";
import userPosts from "./user_posts.sql";

const pool = new pg.Pool({ connectionString: process.env.DATABASE_URL! });
for await (const post of stream(pool, userPosts, { user_id: 1 })) {
  console.log(post);
}
```

Reylo fetches 128 rows first, then aims for 4 MiB per page. To set a fixed page size or a timeout, pass options after the parameters:

```ts
import pg from "pg";
import { stream } from "reylo";
import userPosts from "./user_posts.sql";

const pool = new pg.Pool({ connectionString: process.env.DATABASE_URL! });
const params = { user_id: 1 };
const options = { pageSize: 512, signal: AbortSignal.timeout(5000) };
for await (const post of stream(pool, userPosts, params, options)) {
  console.log(post);
}
```

Each cursor holds a pool connection until it closes. Don't wait for another query on an exhausted pool inside the loop.

- Use a read-only query with `many` cardinality and built-in Postgres column types. Reylo rejects unsupported queries rather than buffering the result.
- For a query without parameters, use `stream(pool, query)` or `stream(pool, query, options)`.
- Leave `pg-cursor` external when bundling. Use a pool without pipelining or `query_timeout`.
- A page holds 1 to 8192 rows. Reylo requests the next page only after you consume the current one.
- A `break` or `throw` closes the cursor. Aborting rejects with `signal.reason` and discards the connection if the cursor is still open. A signal requires a server that supports `client_connection_check_interval`.

### `.runSync()`

For databases that support synchronous operations, you can use `.runSync()`.

```ts
import Database from "better-sqlite3";
import getUser from "./get_user.sql";

const db = new Database("app.db");
const user = getUser.runSync(db, { id: 1 });
//    ^? const user: {
//           id: number;
//           name: string;
//           email: string | null;
//       } | null
```

It works on these drivers:

> **Supported drivers.** - `better-sqlite3`
> - `node:sqlite`
> - `bun:sqlite`
> - the `Database` of `@tursodatabase/database/compat`
> - an `oo1` database of `@sqlite.org/sqlite-wasm`
> - the `Database` of `sql.js`
> - a Durable Object's `ctx.storage.sql`

### `.try()`

To get your database's errors as values, use `.try()`. It returns `{ value }`, or `{ error }` when the database refuses the query:

**main.ts (Postgres)**:

```ts
import createUser from "./create_user.sql";

const result = await createUser.try(db, {
  name: "Ada",
  email: "ada@example.com",
});
if (result.error?.code === "23505") {
  result.error.constraint;
  //           ^? constraint: "users_email_key" | "users_pkey" | undefined
}
```

**main.ts (MySQL)**:

```ts
import createUser from "./create_user.sql";

const result = await createUser.try(db, {
  name: "Ada",
  email: "ada@example.com",
});
if (result.error?.errno === 1062) {
  result.error.key;
  //           ^? key: "users.PRIMARY" | "users.email" | undefined
}
```

**main.ts (SQLite)**:

```ts
import createUser from "./create_user.sql";

const result = await createUser.try(db, {
  name: "Ada",
  email: "ada@example.com",
});
if (result.error?.code === "SQLITE_CONSTRAINT_UNIQUE") {
  result.error.columns;
  //           ^? columns: readonly ["email"] | undefined
}
```

**main.ts (ClickHouse)**:

```ts
import createUser from "./create_user.sql";

const result = await createUser.try(db, {
  id: 1,
  name: "Ada",
});
// the table has too many parts to merge: wait, then insert again
if (result.error?.number === 252) {
  result.error.message;
  //           ^? message: string
}
```

**main.ts (SQL Server)**:

```ts
import createUser from "./create_user.sql";

const result = await createUser.try(db, {
  name: "Ada",
  email: "ada@example.com",
});
if (result.error?.number === 2627) {
  result.error.constraint;
  //           ^? constraint: string | undefined
}
```

**create_user.sql (Postgres)**:

```sql
insert into users (name, email) values (:name, :email)
```

**create_user.sql (MySQL)**:

```sql
insert into users (name, email) values (:name, :email)
```

**create_user.sql (SQLite)**:

```sql
insert into users (name, email) values (:name, :email)
```

**create_user.sql (ClickHouse)**:

```sql
INSERT INTO users (id, name, email)
VALUES ({id:UInt32}, {name:String}, {email:Nullable(String)})
```

**create_user.sql (SQL Server)**:

```sql
insert into users (name, email) values (@name, @email)
```

Each error carries the code its database sent, and the fields its database names:

| Database | Its code | What else it names |
| --- | --- | --- |
| Postgres | `code`, the SQLSTATE | `constraint`, `table`, `column`, `schema`, `detail`, `hint`, `position` |
| MySQL | `errno`, the error's number, and `sqlState` | `key`, `constraint`, `table`, `column` |
| SQLite | `code`, the result code's name, and `errcode` | `table`, `columns`, `constraint` |
| ClickHouse | `number`, the error's number | |
| SQL Server | `number`, the error's number | `constraint`, `table`, `column` |

To name an error, as in a log, import its database's list of names:

```ts
import { postgresErrors } from "reylo";
import createUser from "./create_user.sql";

const result = await createUser.try(db, { name: "Ada", email: "ada@example.com" });
if (result.error) console.error(postgresErrors[result.error.code]); // "unique_violation"
```

The lists are `postgresErrors`, `mysqlErrors`, and `clickhouseErrors`. A bundle holds a list only where the app imports it.

Reylo also narrows each error to the names it can carry. A unique violation names one of the unique keys of the tables the query writes. A trigger or function of your own turns this off. Your database's page lists what it narrows.

- Each driver's error is read into the same fields, and the driver's own error is the `cause`. Any other error, such as a refused connection, still throws.
- A cancelled query rejects with `signal.reason` instead of returning `{ error }`, even when the database reports a cancel error. Any other database error from the query still comes back as `{ error }`.
- The file exports the error's type as `QueryError`. On a synchronous SQLite driver, `.trySync()` returns the result itself.
- On Postgres, any error aborts its transaction, even one `.try()` returned. Every later statement in it fails, and the transaction rolls back. MySQL, SQLite, and SQL Server keep it open after most errors. On Postgres, [`{ savepoint: true }`](https://reylo.dev/docs/typescript#transactions) lets a transaction carry on after one.

### `.readOnly`

To tell whether a query only reads, read `.readOnly`:

```ts
import getUser from "./get_user.sql";

getUser.readOnly;
//      ^? Postgres: Query<{ id: number; }, { id: Id<number, "public.users.id">; name: string; email: string | null; }, "maybeOne", "postgres", QueryError>.readOnly: boolean
//         MySQL: Query<{ id: number; }, { id: number; name: string; email: string | null; }, "maybeOne", "mysql", QueryError>.readOnly: boolean
//         SQLite: Query<{ id: number; }, { id: number; name: string; email: string | null; }, "maybeOne", "sqlite", QueryError>.readOnly: boolean
//         SQL Server: Query<{ id: number; }, { id: number; name: string; email: string | null; }, "maybeOne", "sqlserver", Readonly<SqlserverErrorFields>>.readOnly: boolean
```

It is `true` only when the query can't write or have side effects, so it's safe to retry after a lost connection. It is `false` whenever Reylo can't tell, or for:

- Writes (including after `with`, in `into`, or through a view, policy, or function), row locks, and session changes (`set`, user variables, `set_config`, or named and advisory locks).
- Queries that reach outside the database (linked servers, files, or remote hosts) or run code Reylo can't read.

On Postgres, a function from you or an extension counts by its declared volatility (`volatile` by default). On MySQL, a query that calls a stored function is always `false`. On SQL Server, a query that reads tables is `false` for a login without `VIEW DEFINITION`.

When `.extend()` adds a filter or sort to the SQL, `.readOnly` is `false`. Reylo hasn't analyzed that SQL. Paging and counting keep the statement's own flag. A count drops sorts, so only a filter makes its `.readOnly` `false`.

### `.bindClient()`

To bind the query to a client, call `.bindClient()`:

```ts
import getUser from "./get_user.sql";

const get = getUser.bindClient(db);
const user = await get({ id: 1 });
```

### `.bindParams()`

To bind parameters without running the query, call `.bindParams()`:

```ts
import getUser from "./get_user.sql";

const bound = getUser.bindParams({ id: 1 });
```

Parameters are type-checked in `.bindParams()`. Pass bound queries to [`batch()`](https://reylo.dev/docs/typescript#batch) to run them atomically in one request.

### `batch()` (preview)

To run bound queries atomically on a driver with native batching, pass them to `batch()`:

**Neon**:

```ts
import { neon } from "@neondatabase/serverless";
import { batch } from "reylo";
import createUser from "./create_user.sql";
import getUser from "./get_user.sql";

const sql = neon(process.env.DATABASE_URL!);

const [, user] = await batch(sql, [
  createUser.bindParams({ name: "Ada" }),
  getUser.bindParams({ id: 1 }),
]);
```

**libSQL**:

```ts
import { createClient } from "@libsql/client";
import { batch } from "reylo";
import createUser from "./create_user.sql";
import getUser from "./get_user.sql";

const db = createClient({
  url: process.env.DATABASE_URL!,
  authToken: process.env.DATABASE_AUTH_TOKEN,
  intMode: "bigint",
});

const [, user] = await batch(db, [
  createUser.bindParams({ name: "Ada" }),
  getUser.bindParams({ id: 1 }),
]);
```

The return value is a tuple of each query's `.run()` result, or an array when built with `.map()`. Parameters are checked and encoded before sending. If any statement fails, `batch()` rejects with the driver's error and writes nothing. An error starting with "The batch committed" happened while reading a result after every write landed. On libSQL, set `intMode: "bigint"`: with the default, an integer past 2^53 throws a `RangeError`, which over `libsql://` can come after the commit.

Supported clients:

- **Neon (`@neondatabase/serverless` 0.9.5+):** The `neon()` HTTP function, sent as one `sql.transaction([...])` HTTP request.
- **libSQL (`@libsql/client`):** A client (`libsql://` or `file:`) or a transaction from `client.transaction()`.
- **Turso's engine (`@tursodatabase/database` 0.7+):** The `connect()` database, a `.transactionAsync()` transaction, or the synchronous `Database` from `@tursodatabase/database/compat`.
- **Cloudflare D1:** A D1 binding or a session from `.withSession()` ([D1 batches](https://reylo.dev/docs/d1#batches)).
- **Drizzle:** A Drizzle connection over any client above, or a Drizzle transaction over libSQL or Turso.

Inside an open transaction, the batch runs in it. A statement that fails leaves the ones before it to the transaction. There, "The batch committed" means the batch ran in it. On libSQL and Turso, a batch whose queries only read runs as a read transaction, so read-only tokens work. Any other batch runs as a write transaction. On Turso's engine, a `BIGINT` past 2^53 in a batch's result throws after the commit, where `.run()` returns it exactly. So does a whole `REAL` past 2^53 in a column that may hold an `INTEGER`. Every other client is refused. Use `.run()` inside the driver's own transaction instead. Passing a MySQL, ClickHouse or SQL Server query is a type error. So is mixing two databases' queries.

### `.watch()` (preview)

To watch a query on a live-query client, call `.watch()`. Pass a client implementing `~standard.watch`, the query's parameters, and optional client options:

```ts
import getUser from "./get_user.sql";

const stream = getUser.watch(live, { id: 1 }, { every: 5000 });
```

Reylo has no live-query engine of its own. Parameters match `.run()` and are omitted when a query takes none. The client decides the options type, return type, and which queries pass the type check. For example, a diffing client can require `ordered: true` from [Standard Query](https://reylo.dev/docs/postgres#standard-query), while a polling client can accept any order. Passing a client without `~standard.watch` or for another dialect fails the type check and throws a `TypeError`. A query that may write throws one too.

#### Binding and dynamic queries

Calling `.bindClient()` on a live-query client exposes `.watch()` on the returned function. Calling `.bindParams()` exposes `.watch()` on the bound query:

```ts
import getUser from "./get_user.sql";

const get = getUser.bindClient(live);
const stream = get.watch({ id: 1 }, { every: 5000 });

const bound = getUser.bindParams({ id: 1 });
const sameStream = bound.watch(live, { every: 5000 });
```

You can watch a read-only query with paging or a count. A count narrows a list query to one row. On polling clients, `.watch()` throws a `TypeError` if the SQL includes a filter or sort from `.extend()`, even on a bound query.

#### Implementing a client

Implement `StandardWatchV1` from `reylo` on a client's `"~standard"` object. Like Standard Schema, `StandardWatchV1` is type-only, so a library can copy it with no runtime dependency:

```ts
import type { StandardWatchV1 } from "reylo";

interface PollTypes extends StandardWatchV1.Types {
  readonly options: { readonly every?: number };
  readonly result: AsyncIterable<this["output"]>;
  // optional: a one-key object instead of unknown refuses a query at type-check time
  // readonly requires: this["isList"] extends false ? unknown
  //   : this["ordered"] extends true ? unknown
  //   : { readonly "A watched list needs a total order": true };
}

const client: StandardWatchV1<"postgres", PollTypes> = {
  "~standard": {
    version: 1,
    vendor: "poll",
    watch: {
      dialect: "postgres",
      subscribe(query, input, options) {
        // run query["~standard"].query: encode(input), then decode(rows), every `every` ms
      },
    },
  },
};
```

Inside `StandardWatchV1.Types`, a client reads query metadata through `this` and defines its own types:

| Member | Role |
| --- | --- |
| `this["input"]`, `this["output"]` | Inferred parameter and decoded result types |
| `this["cardinality"]`, `this["isList"]`, `this["ordered"]` | Row count, whether the result is a list (`boolean` when the cardinality is unknown), and total-order flag |
| `options`, `result` | Caller options type and `.watch()` return type |
| `requires` (optional) | `unknown` when accepted, or a one-key object naming why the type check refuses the query |

Each call to `subscribe(query, input, options)` receives the query object, the caller's input, and options as passed. When the caller leaves the parameters out, `input` is `undefined`.

## Parameters

Reylo infers parameter types from your SQL and checks every value passed to `.run()`.

### Named parameters

Write parameters as `:name` (or `@name` on SQL Server) and pass an object with those keys to `.run()`. Where the query doesn't pin down a type, add a [cast](https://reylo.dev/docs/typescript#casts) such as `:q::text`:

`main.ts`:

```ts
import searchUsers from "./inferred_search_users.sql";

const users = await searchUsers.run(db, { q: "ada" });
```

`inferred_search_users.sql`:

```sql
select id, name
from users
where name like concat('%', :q::text, '%')
```

### Nullable and optional parameters

Parameters are required and non-null by default. To accept `null` or make a parameter optional, cast it to `nullable(…)` in your SQL:

`main.ts`:

```ts
import postsByUser from "./inferred_posts_by_user.sql";

// user_id is inferred as optional: { user_id?: number | null }
await postsByUser.run(db, { user_id: 1 });
await postsByUser.run(db, { user_id: null });
await postsByUser.run(db, {}); // omitting a nullable parameter passes NULL
```

`inferred_posts_by_user.sql`:

```sql
select id, title
from posts
where user_id = coalesce(:user_id::nullable(int), user_id)
```

A parameter written directly into a nullable column without a cast is also nullable and optional:

`main.ts`:

```ts
import createUser from "./create_user.sql";

// email is nullable in the schema, so it can be omitted or set to null
await createUser.run(db, { name: "Ada" });
await createUser.run(db, { name: "Grace", email: null });
```

`create_user.sql`:

```sql
insert into users (name, email) values (:name, :email)
```

Writing `coalesce(:x, col)` or `:x is null` does not make `:x` nullable on its own; add `::nullable(…)` to accept `null`. Any other parameter rejects `null` or omission at compile time and throws in `.run()`.

### Casts

Where a query doesn't pin down a parameter's type, cast it. Reylo compiles the cast to each database's own syntax:

Postgres:

```sql
select id, name
from users
where name like concat('%', :q::text, '%')
```

```ts
// Params
{ q: string }
// Returns
{ id: Id<number, "public.users.id">; name: string }[]
```

MySQL and SQLite:

```sql
select id, name
from users
where name like concat('%', :q::text, '%')
```

```ts
// Params
{ q: string }
// Returns
{ id: number; name: string }[]
```

Where nothing gives a parameter a type:

**When a parameter's type cannot be inferred**

It's an error that says to [cast it](https://reylo.dev/docs/typescript#casts), unless [`allow_untyped_params: true`](https://reylo.dev/docs/configuration#allow_untyped_params) types it `unknown`.

**Postgres**

Postgres types a parameter from its context. A bare `select :x` is a `string`, and `select :x is null` needs a cast.

**MySQL**

A bare `select :x` is a `string`. Beside a bare `NULL`, like `greatest(null, :x)` or `coalesce(:x, null, 1)`, MySQL types `:x` as a binary string. Inside an aggregate, a `case` without `else` like `min(case when id = 1 then :x end)` types the column as binary too. So the same query returns bytes on one driver and text on another.

Reylo reports an error there, even with `allow_untyped_params: true`. Write MySQL's own `cast()` instead of `:x::text`, which compiles to a bare placeholder:

```sql
select greatest(null, cast(:x as char))
```

Use `cast(:x as binary)` or `:x::binary` when the parameter should be bytes.

**SQLite**

A bare `select :x` has no type until a cast gives it one. Neither does an argument of a table-valued function, except `json_each` and `json_tree`:

```sql
select length(:text::text) as n
```

A function your application registers fails the type check. Reylo prepares the statement in its own SQLite, which doesn't have it. Apply that function in TypeScript instead.

**ClickHouse**

ClickHouse infers no parameter types. Declare each one as `{x:String}` or `:x::String`; a bare `:x` is an error.

**SQL Server**

SQL Server types a parameter from its context, and a bare `select @x` is an error until a cast types it:

```sql
select len(@text::text) as n
```

### Repeated parameters

You can reuse a parameter name in the same statement. Reylo takes the narrowest type among its uses, one whose values every other use accepts:

```sql
-- email is nullable, so the comparison narrows :email to string (not null)
update users set email = :email where id = :id and email <> :email
```

A repeated parameter accepts `null` only when every use accepts `null`. Tighter limits win within the same kind, such as `varchar(20)` beside `text` or `int` beside `bigint`. Uses of different kinds, differing casts, or incompatible limits error and name the fix. On Postgres, a test like `:min is null` still needs a cast at each use.

## Primitives

Reylo decodes values itself so every driver agrees: 64-bit integers are `bigint` and decimals are strings. Instants decode as UTC ISO 8601 strings instead of `Date`, or override with [`js.codecs`](https://reylo.dev/docs/configuration#jscodecs):

**Postgres**

**TypeScript**

| SQL type | TypeScript |
| --- | --- |
| `smallint`, `integer`, `oid` | `number` |
| `bigint` | `bigint` |
| `real`, `double precision` | `number` |
| `numeric`, `money` | `string` |
| `text`, `varchar`, `char` | `string` |
| `boolean` | `boolean` |
| `uuid` | `string` |
| `date` | `string`, as `2026-10-20` |
| `timestamp` | `string`, as `2026-10-20T10:00:00.123456` |
| `timestamptz` | `string`, the instant in UTC, as `2026-10-20T08:00:00.123456Z` |
| `time`, `timetz` | `string` |
| `interval` | `string`, an ISO 8601 duration, as `P1DT2H3M4S` |
| `json`, `jsonb` | `Json`, any JSON value, unless [its schema or the query](https://reylo.dev/docs?example=json#inference) types it |
| `bytea` | `Uint8Array` |
| An array | an array of its element type, a `NULL` element `null` |
| An enum | the union of its labels |
| A domain | its base type |
| A row value of a table, a subquery or a composite type | an object of its fields |
| `point`, `box`, `circle` and the other geometric types | an object of its fields, as `{ x, y }` |
| A range | an object of its bounds, as `{ lower: 1, upper: 5, bounds: "[)" }`; a multirange an array of them |
| pgvector's `vector`, `halfvec` | `number[]` |
| `hstore` | `Record<string, string \| null>` |
| Every other type (`inet`, `cidr`, `tsvector`, `xml`, …) | a `string`, as the database writes it |

**Rust**

| SQL type | Rust |
| --- | --- |
| `smallint`, `integer`, `oid` | `i16`, `i32`, sqlx's `Oid` |
| `bigint` | `i64` |
| `real`, `double precision` | `f32`, `f64` |
| `numeric`, `money` | `rust_decimal::Decimal` or `bigdecimal::BigDecimal`, sqlx's `PgMoney` |
| `text`, `varchar`, `char` | `String` |
| `boolean` | `bool` |
| `uuid` | `uuid::Uuid` |
| `date` | `chrono::NaiveDate`, or `time::Date` |
| `timestamp` | `chrono::NaiveDateTime`, or `time::PrimitiveDateTime` |
| `timestamptz` | `chrono::DateTime<Utc>`, or `time::OffsetDateTime` |
| `time`, `timetz` | `chrono::NaiveTime`, or `time::Time`; `timetz` not yet |
| `interval` | sqlx's `PgInterval` |
| `json`, `jsonb` | `serde_json::Value`, or sqlx's `Json` of a struct |
| `bytea` | `Vec<u8>` |
| `inet`, `cidr` | `ipnetwork::IpNetwork`, or `ipnet::IpNet` |
| `macaddr` | `mac_address::MacAddress` |
| `bit`, `varbit` | `bit_vec::BitVec` |
| An array | a `Vec` of its element type, each an `Option` where an element can be NULL |
| An enum | an enum the module holds |
| A domain | its base type |
| A row value of a table, a subquery or a composite type | not yet: cast it to `text` |
| `point`, `box`, `circle` and the other geometric types | sqlx's `PgPoint`, `PgBox`, `PgCircle` and the rest |
| A range | not yet: cast it to `text` |
| pgvector's `vector`, `halfvec` | `pgvector::Vector`, `pgvector::HalfVector`, with Reylo's `pgvector` feature |
| `hstore` | sqlx's `PgHstore` |
| Every other type (`macaddr8`, `tsvector`, `xml`, …) | not yet: cast it to `text` |

**MySQL**

**TypeScript**

| SQL type | TypeScript |
| --- | --- |
| `TINYINT`, `SMALLINT`, `MEDIUMINT`, `INT`, `YEAR` | `number` |
| `BOOLEAN` (a `TINYINT(1)`), `BIT(1)` | `boolean` |
| A comparison, `IS NULL`, `IN`, `BETWEEN`, `LIKE`, `EXISTS`, `NOT`, `AND`, `OR` | `boolean` |
| `BIGINT`, `count(*)` | `bigint` |
| `DECIMAL` | `string` |
| `FLOAT`, `DOUBLE` | `number` |
| `CHAR`, `VARCHAR`, `TEXT` | `string` |
| `ENUM` | the union of its labels |
| `SET` | a `Set` of its labels |
| `DATE` | `string`, as `2026-10-20` |
| `DATETIME`, `TIMESTAMP` | `string`, as `2026-10-20T10:00:00.123` |
| `TIME` | `string` |
| `JSON` | `Json`, any JSON value, unless [its schema or the query](https://reylo.dev/docs?example=json#inference) types it |
| `BINARY`, `VARBINARY`, `BLOB`, `BIT` wider than 1 | `Uint8Array` |
| `VECTOR` | `number[]` |

**Rust**

| SQL type | Rust |
| --- | --- |
| `TINYINT`, `SMALLINT`, `MEDIUMINT`, `INT`, `YEAR` | `i8`, `i16`, `i32`, `i32`, `u16`; `u8` to `u32` when `UNSIGNED` |
| `BOOLEAN` (a `TINYINT(1)`), `BIT(1)` | `bool` |
| A comparison, `IS NULL`, `IN`, `BETWEEN`, `LIKE`, `EXISTS`, `NOT`, `AND`, `OR` | `bool` |
| `BIGINT`, `count(*)` | `i64`, or `u64` when `UNSIGNED` |
| `DECIMAL` | `rust_decimal::Decimal` or `bigdecimal::BigDecimal` |
| `FLOAT`, `DOUBLE` | `f32`, `f64` |
| `CHAR`, `VARCHAR`, `TEXT` | `String` |
| `ENUM` | an enum the module holds; a `String` for one label |
| `SET` | `String`, its labels joined by commas |
| `DATE` | `chrono::NaiveDate`, or `time::Date` |
| `DATETIME`, `TIMESTAMP` | `chrono::NaiveDateTime`, `chrono::DateTime<Utc>`; or `time::PrimitiveDateTime`, `time::OffsetDateTime` |
| `TIME` | sqlx's `MySqlTime` |
| `JSON` | `serde_json::Value`, or sqlx's `Json` of a struct |
| `BINARY`, `VARBINARY`, `BLOB` | `Vec<u8>` |
| `BIT` wider than 1 | `u64` |
| `VECTOR` | not yet |

**SQLite**

**TypeScript**

| Declared type | TypeScript |
| --- | --- |
| `INTEGER`, `INT`, `count(*)` | `number` |
| `BIGINT`, `INT8`, `UNSIGNED BIG INT` | `bigint` |
| `REAL` | `number` |
| `TEXT` | `string` |
| `BLOB` | `Uint8Array` |
| `BOOLEAN`, `BOOL` | `boolean` |
| A comparison, `IS NULL`, `IN`, `BETWEEN`, `LIKE`, `EXISTS`, `NOT`, `AND`, `OR` | `boolean` |
| `NUMERIC`, `DATE`, `DATETIME` | `number \| string` |
| No type, or `ANY` in a `STRICT` table | `unknown` |
| `json_object(…)`, `json_group_array(…)` | [the object or array it builds](https://reylo.dev/docs?example=json#inference) |

**Rust**

| Declared type | Rust |
| --- | --- |
| `INTEGER`, `INT`, `count(*)` | `i64` |
| `BIGINT`, `INT8`, `UNSIGNED BIG INT` | `i64` |
| `REAL` | `f64` |
| `TEXT` | `String` |
| `BLOB` | `Vec<u8>` |
| `BOOLEAN`, `BOOL` | `bool` |
| A comparison, `IS NULL`, `IN`, `BETWEEN`, `LIKE`, `EXISTS`, `NOT`, `AND`, `OR` | `bool` |
| `NUMERIC`, `DATE`, `DATETIME` | not yet: cast it, as `cast(x as real)` |
| No type, or `ANY` in a `STRICT` table | not yet: cast it |
| `json_object(…)`, `json_group_array(…)` | sqlx's `Json` of what it builds |

**ClickHouse**

**TypeScript**

| SQL type | TypeScript |
| --- | --- |
| `Int8`, `Int16`, `Int32`, `UInt8`, `UInt16`, `UInt32` | `number` |
| `Int64` to `Int256`, `UInt64` to `UInt256`, `count()` | `bigint` |
| `Float32`, `Float64`, `BFloat16` | `number` |
| `Decimal` | `string` |
| `String`, `FixedString` | `string` |
| `Bool` | `boolean` |
| `UUID`, `IPv4`, `IPv6` | `string` |
| `Date`, `Date32` | `string`, as `2026-10-20` |
| `DateTime`, `DateTime64` | `string`, the instant in UTC, as `2026-10-20T08:00:00.123Z` |
| `Enum8`, `Enum16` | the union of its labels |
| `Array(T)` | an array of its element type |
| `Tuple(…)` | a tuple, or an object of its fields where they have names |
| `Map(K, V)` | an array of `{ key, value }` pairs |
| `Nullable(T)` | `T \| null` |
| `LowCardinality(T)` | the type of `T` |
| `JSON`, `Dynamic`, `AggregateFunction`, an interval, `Time`, `Time64` | not yet: select it as [a type Reylo reads](https://reylo.dev/docs/clickhouse#unread-types) |

**Rust**

The Rust crate has no ClickHouse support yet: sqlx has no ClickHouse driver.

**SQL Server**

**TypeScript**

| SQL type | TypeScript |
| --- | --- |
| `tinyint`, `smallint`, `int`, `count(*)` | `number` |
| `bigint`, `count_big(*)` | `bigint` |
| `bit` | `boolean` |
| `decimal`, `numeric`, `money`, `smallmoney` | `string` |
| `float`, `real` | `number` |
| `char`, `varchar`, `nchar`, `nvarchar`, `text`, `ntext`, `xml` | `string` |
| `binary`, `varbinary`, `image`, `rowversion` | `Uint8Array` |
| `uniqueidentifier` | `string`, in capitals |
| `date` | `string`, as `2026-10-20` |
| `time` | `string` |
| `datetime2`, `datetime`, `smalldatetime` | `string`, as `2026-10-20T10:00:00.123` |
| `datetimeoffset` | `string`, with the offset it was written with, as `2026-10-20T10:00:00.123+05:30` |
| A `for json` subquery, `json_object(…)`, `json_array(…)` | [the object or array it builds](https://reylo.dev/docs?example=json#inference) |

**Rust**

The Rust crate has no SQL Server support yet: sqlx has no SQL Server driver.

Each database's page has every rule and edge case: [Postgres](https://reylo.dev/docs/postgres#data-types), [MySQL](https://reylo.dev/docs/mysql#data-types), [SQLite](https://reylo.dev/docs/sqlite#data-types), [ClickHouse](https://reylo.dev/docs/clickhouse#data-types), and [SQL Server](https://reylo.dev/docs/sqlserver#data-types).

## Dynamic queries (preview)

Filter, sort, and page a list query dynamically with `.extend()`, or count its rows with `count()`. Values bind as parameters, and the database uses your indexes:

`main.ts`:

```ts
import { limit, offset, orderBy, where } from "reylo";
import userPosts from "./user_posts.sql";

let posts = userPosts;
if (search !== undefined) {
  posts = posts.extend(where`${userPosts.$title} ilike ${`%${search}%`}`);
}

const page = await posts
  .extend(
    where`${userPosts.$published_at} is not null`,
    orderBy`${userPosts.$published_at} desc nulls last`,
    limit(20),
    offset(40),
  )
  .run(db, { user_id: 3 });
```

`user_posts.sql`:

```sql
select id, title, published_at
from posts
where user_id = :user_id
```

Calling `.extend()` returns a new query and leaves the original unchanged. That query keeps the same `$`-prefixed columns, so `posts.$title` works too.

**Generated SQL**

Reylo wraps your statement unchanged inside an outer query:

```sql
select * from (
select id, title, published_at
from posts
where user_id = $1
) reylo_query where (reylo_query."title" ilike $2) and (reylo_query."published_at" is not null) order by reylo_query."published_at" desc nulls last limit $3 offset $4
```

Postgres, MySQL, and SQLite merge the wrapper into plain statements so the planner uses your indexes. Turso's own engine doesn't merge it yet ([tursodatabase/turso#1534](https://github.com/tursodatabase/turso/issues/1534)), so an `.extend()` query reads every row there. If the statement groups or aggregates rows, or uses `DISTINCT` or window functions, outer filters may run afterward. With `count()`, Reylo selects `count(*)` over the same wrapper.

In runtimes without a bundler, import the clause helpers from `"reylo/clauses"` to avoid loading the rest of `reylo`:

```ts
import { where, orderBy, limit, offset, sql, count } from "reylo/clauses";
```

### Filters

Write filters in your database's SQL with the `where` tag, using `$`-prefixed columns on the query. Each `$` column becomes a quoted identifier, and other values bind as parameters:

```ts
import { where } from "reylo";
import userPosts from "./user_posts.sql";

let posts = userPosts.extend(where`${userPosts.$title} ilike ${"Release%"}`);
if (since !== undefined) {
  posts = posts.extend(where`${userPosts.$published_at} >= ${since}`);
}

const rows = await posts.run(db, { user_id: 3 });
```

Multiple `where` filters join with `and`, each wrapped in parentheses so an `or` keeps its precedence. Values you interpolate must be bindable data:

| Allowed | Refused |
| --- | --- |
| Strings, numbers, bigints, booleans, `null`, and bytes (`Uint8Array`, `Buffer`) | `undefined`, arrays outside Postgres, nested clauses, and queries |
| Values of a [`js.codecs`](https://reylo.dev/docs/configuration#jscodecs) type (such as `Temporal.Instant`, `Decimal`, `Float32Array`, or `Address4`) on Postgres and MySQL, when the query uses a codec | Codec values on SQLite, on queries with no codec column or parameter, or types the dialect lacks (`Temporal.Instant`, `Temporal.PlainTime`, and IP addresses on MySQL) |
| Arrays of those values on Postgres (for `= any(${ids}::int[])` or `= any(${days}::date[])`) | Other objects, including plain objects, `Date`, and other class instances (bind `JSON.stringify(value)`, `date.toISOString()`, or `decimal.toString()` and cast where needed) |

Match how the column stores dates: SQLite's `datetime()` writes `YYYY-MM-DD HH:MM:SS`, not ISO `T`.

Use the `sql` tag for reusable or dynamic fragments. Nesting a `sql` fragment inside `where` or `orderBy` inlines its SQL:

```ts
import { sql, where } from "reylo";
import userPosts from "./user_posts.sql";

const published = sql`${userPosts.$published_at} is not null`;

const rows = await userPosts
  .extend(where`${published} and ${userPosts.$title} ilike ${"%postgres%"}`)
  .run(db, { user_id: 3 });
```

### Sorting

Write sorts in your database's `ORDER BY` syntax with the `orderBy` tag. Multiple `orderBy` sorts apply in the order given:

```ts
import { orderBy } from "reylo";
import userPosts from "./user_posts.sql";

const rows = await userPosts
  .extend(
    orderBy`${userPosts.$published_at} desc nulls last`,
    orderBy`${userPosts.$id} asc`,
  )
  .run(db, { user_id: 3 });
```

For user-chosen sorts, pick from a fixed map of `sql` fragments instead of interpolating raw strings. Columns come only from the query itself, so a request cannot pick an arbitrary column:

```ts
import { orderBy, sql } from "reylo";
import userPosts from "./user_posts.sql";

const sorts = {
  newest: sql`${userPosts.$published_at} desc nulls last`,
  title: sql`${userPosts.$title} asc`,
};

const rows = await userPosts
  .extend(orderBy`${sorts[input.sort ?? "newest"]}`)
  .run(db, { user_id: 3 });
```

Passing a bound value as a whole sort key, like `` orderBy`${input.sort} desc` ``, throws because every row would sort identically. Values inside a sort expression, like `` orderBy`abs(${userPosts.$id} - ${target})` ``, are allowed.

### Pagination

Page results with `limit()` and `offset()`:

```ts
import { limit, offset, orderBy } from "reylo";
import userPosts from "./user_posts.sql";

const rows = await userPosts
  .extend(
    orderBy`${userPosts.$id} desc`,
    limit(20),
    offset(((input.page ?? 1) - 1) * 20),
  )
  .run(db, { user_id: 3 });
```

Both `limit()` and `offset()` take whole numbers of 0 or more. Pass each at most once, after filters and sorts. Calling `offset()` without `limit()` returns every remaining row.

For cursor pagination, filter past the last returned key and sort on that column. An index on it serves each page without scanning and discarding earlier rows:

```ts
import { limit, orderBy, where } from "reylo";
import userPosts from "./user_posts.sql";

const next = await userPosts
  .extend(
    where`${userPosts.$id} < ${lastId}`,
    orderBy`${userPosts.$id} desc`,
    limit(20),
  )
  .run(db, { user_id: 3 });
```

### Row counts

Wrap a query in `count()` to count the rows your filters keep. Calling `.run()` resolves to a `number`:

```ts
import { count, where } from "reylo";
import userPosts from "./user_posts.sql";

let posts = userPosts;
if (search !== undefined) {
  posts = posts.extend(where`${userPosts.$title} ilike ${`%${search}%`}`);
}

const total = await count(posts).run(db, { user_id: 3 });
//    ^? const total: number
```

Any `orderBy` sort is dropped when counting, since order never changes a count. Counting a query with `limit()` or `offset()` throws. A count query has no `$` columns and cannot be extended further.

**Query rules**

A query using `.extend()` clauses or `count()` must follow these rules:

- **List queries only.** The statement must return a list of rows (`many`). Single-row queries, write statements, and row-locking clauses like `for update` are refused.
- **No outer `order by` or `limit`.** Leave sorting and pagination out of the `.sql` file. Inner `order by` or `limit` clauses inside a CTE are allowed.
- **Unique named columns.** Every selected column must have a unique name, checked case-insensitively on MySQL and SQLite. Unnamed single-column expressions need an `as` alias.
- **Matching query columns.** Columns in a filter or sort must belong to that query. Passing another query's column that this one lacks is a type error.
- **Clause order.** Pass filters and sorts in any order before `limit()` or `offset()`. Call `count(query)` without `limit()` or `offset()`; a count query takes no further `.extend()` calls.
- **Values outside quotes.** Interpolating inside a string, quoted name, or comment throws. Write `` like ${`%${q}%`} ``, never `like '%${q}%'`. Fragments with an unclosed string, quoted name, or comment throw too.
- **SQLite and volatile columns.** SQLite merges the wrapper into the statement, so a column calling `random()` recomputes when filtered or sorted. Filtering `r > 0` on `random() as r` can still return rows below 0.
- **Postgres, MySQL, and SQLite.** ClickHouse and SQL Server are not supported.

## Observability

Trace queries and catch Postgres schema drift at run time.

### Tracing

Subscribe to Node's [tracing channel](https://nodejs.org/api/diagnostics_channel.html#class-tracingchannel) `reylo:query` to wrap each query in a span (streams are untraced):

```ts
import { tracingChannel } from "node:diagnostics_channel";
import type { QueryTrace } from "reylo";

const queries = tracingChannel<QueryTrace & { span: Span }>("reylo:query");

queries.subscribe({
  start(ctx) {
    ctx.span = tracer.startSpan("db.query", {
      attributes: {
        "db.query.summary": ctx.query.source,
        "db.query.text": ctx.query.sql,
      },
    });
  },
  error(ctx) {
    ctx.span.recordException(ctx.error);
  },
  end(ctx) {
    if (ctx.sync) ctx.span.end();
  },
  asyncEnd(ctx) {
    ctx.span.end();
  },
});
```

Each event carries the `query`, its `params` and the `client`. A later event adds `result` or `error` and sets `changed` when a Postgres column changed type ([Schema drift](https://reylo.dev/docs/typescript#schema-drift)). Calls to `.runSync()` and `.trySync()` set `sync` and end on `end`. Every other call ends on `asyncEnd`.

The channel is there on Node, on Bun, and on Cloudflare Workers with the `nodejs_compat` flag. Elsewhere, queries run untraced.

### Schema drift

On Postgres, Reylo compares each result column's type OID against the type your query was built with. No extra query runs.

When a migration retypes a column, Reylo emits a `REYLO_COLUMN_RETYPED` warning once per query per process:

```text
(node:4821) [REYLO_COLUMN_RETYPED] Warning: queries/get_user.sql: "cm_id" came back as int, but the query was built when it was text. Until the next build, its values may not match the query's types.
```

Route it to your logger through `process.on("warning")`, or silence it with `--no-warnings`. Runtimes without `process.emitWarning` log with `console.warn` instead:

```ts
process.on("warning", (warning) => {
  if (warning.code === "REYLO_COLUMN_RETYPED") {
    logger.warn(warning.message);
  }
});
```

Each `reylo:query` event also sets `changed` to the list of retyped columns before `asyncEnd`, and before `error` when reading the result failed:

```ts
queries.subscribe({
  asyncEnd({ query, changed }) {
    if (changed) {
      logger.warn(`${query.source}: ${changed.join(", ")} changed type since the build`);
    }
  },
});
```

When every column matches or the driver doesn't report column types, `changed` is omitted. Drift detection works on every Postgres driver whose result carries column type OIDs, and skips five cases:

- **Dropped `NOT NULL`.** The column's type doesn't change, so `null` can still return where TypeScript expects a value.
- **Added columns under `select *`.** Extra columns are skipped so you can add columns before deploying new code.
- **Same kind of value.** Retypes Reylo reads the same way, like `int4` to `int2` or `varchar` to `text`.
- **Types your database created.** A retype to an enum, a composite or an extension's type, like `hstore` or `vector`.
- **Other databases.** MySQL, SQLite, and SQL Server aren't checked, and [ClickHouse](https://reylo.dev/docs/clickhouse#nullability) throws on any mismatch.
