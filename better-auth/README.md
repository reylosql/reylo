# @reylosql/better-auth

Run [Better Auth](https://www.better-auth.com) on your [Reylo](https://reylo.dev) connection:

```ts
import { betterAuth } from "better-auth";
import { reyloAdapter } from "@reylosql/better-auth";
import { db } from "./db.ts"; // your reylo(client)

export const auth = betterAuth({
  database: reyloAdapter(db),
});
```

It works with every Reylo driver on Postgres, MySQL, SQLite, and SQL Server.

Write Better Auth's tables into `reylo/schema.sql`, then migrate:

```sh
npx auth@latest generate
reylo migrate new add_auth
reylo migrate dev
```

Docs: [reylo.dev/docs/better-auth](https://reylo.dev/docs/better-auth)
