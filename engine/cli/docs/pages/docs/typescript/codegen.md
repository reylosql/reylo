# TypeScript codegen

> Write every .sql file's typed query into one TypeScript file with reylo generate:typescript, with no content mapper, bundler plugin, or TypeScript 7.1.

Write all your queries to one TypeScript file:

```terminal
$ npx reylo generate:typescript 'src/queries/**/*.sql' --out src/queries.ts
✓ Wrote src/queries.ts
```

Each `.sql` file becomes an export named in camelCase:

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

## Types

Each export's parameter and row types live on its namespace:

```ts
import { getUser } from "./queries.ts";

const params: getUser.Params = { id: 1 };
const user: getUser.Row | null = await getUser.run(db, params);
```

## Names

Two `.sql` files with the same camelCase export name fail, whatever folders they live in:

```terminal
$ npx reylo generate:typescript 'src/queries/**/*.sql' --out src/queries.ts
✗ src/queries/admin/get-user.sql and src/queries/users/get_user.sql are both the export getUser: rename one
```

## CI

Regenerate in CI against its database and fail if the committed file is out of date:

```sh
npx reylo generate:typescript 'src/queries/**/*.sql' --out src/queries.ts && git diff --exit-code
```

An edited query runs its old SQL until you regenerate the file.
