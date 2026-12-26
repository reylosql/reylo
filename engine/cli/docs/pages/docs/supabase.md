# Supabase

> Use Reylo with Supabase. Covers direct and session-pooler connections, postgres.js and pg, local CLI workflows, CI, exact floats and Row Level Security.

A Supabase project is a Postgres database, so everything on the [Postgres](https://reylo.dev/docs/postgres) page applies.

| | |
| --- | --- |
| Dialect | Postgres |
| The type check reads | The direct connection or the session pooler. In development, the database that `supabase start` runs |
| Drivers | postgres.js or `pg`, through any of Supabase's connections |
| Migrations | The Supabase CLI's, in `supabase/migrations`, applied to the local database. Or [`reylo migrate`](https://reylo.dev/docs/migrate), through the session pooler or the direct connection, never port 6543 |
| JavaScript client | Not supported by `.run()`. It calls Supabase's REST API ([Drivers](https://reylo.dev/docs/supabase#drivers)) |

```sql
create table notes (
  id uuid primary key default gen_random_uuid(),
  -- on supabase: references auth.users (id)
  user_id uuid not null,
  body text not null,
  created_at timestamptz not null default now()
);
```

## Connection

Give the type check the direct connection or the session pooler, never the transaction pooler:

`.env`:

```sh
# the transaction pooler, for your app
DATABASE_URL=postgresql://postgres.<ref>:…@<pooler host>:6543/postgres
# the session pooler, for the type check
DIRECT_URL=postgresql://postgres.<ref>:…@<pooler host>:5432/postgres
```

Then point Reylo at the direct connection:

`.reylo.yaml`:

```yaml
# the direct connection or the session pooler, never the shared pooler's port 6543
direct_url: ${DIRECT_URL:-${DATABASE_URL}}
```

About these connections:

- The type check prepares each query on its session. The transaction pooler shares sessions between clients, so their prepared queries collide. The type check refuses its port, 6543.
- Copy each connection string from the Connect panel of your project's dashboard.
- The direct connection is IPv6 only, unless your project has Supabase's IPv4 add-on. On a network without IPv6, use the session pooler.
- Without a TLS setting in the URL, Reylo tries TLS first (`sslmode=prefer`). To require encryption, add `sslmode=require`. To verify Supabase's certificate too, download it from your project's database settings and [pass it in the URL](https://reylo.dev/docs/configuration#direct_url).

## Drivers

Run queries with postgres.js or `pg`. For the transaction pooler, create the postgres.js client with `prepare: false`:

`postgres.js`:

```ts
import postgres from "postgres";
import { reylo } from "reylo/adapters/postgres";
import getNote from "./get_note.sql";

// the transaction pooler, on port 6543
const db = reylo(postgres(process.env.DATABASE_URL!, { prepare: false }));
const note = await db.run(getNote, { id: noteId });
```

**pg**:

```ts
import pg from "pg";
import { reylo } from "reylo/adapters/pg";
import getNote from "./get_note.sql";

// any of supabase's connections, with no setting
const db = reylo(new pg.Pool({ connectionString: process.env.DATABASE_URL! }));
const note = await db.run(getNote, { id: noteId });
```

`get_note.sql`:

```sql
select id, body, created_at from notes where id = :id::uuid
```

Through the transaction pooler:

- Reylo prepares its queries on postgres.js as postgres.js prepares its own. With `prepare: false`, they run unprepared too.
- On `pg`, Reylo's queries are unnamed statements. The transaction pooler runs them with no setting.
- Supabase's [Postgres.js guide](https://supabase.com/docs/guides/database/postgres-js) notes that postgres.js pipelines queries, and the transaction pooler can answer them out of order.
- The `@supabase/supabase-js` client calls Supabase's REST API, which takes no SQL. For your Reylo queries, create a postgres.js or `pg` client.

## Local development

Point the type check at the database that `supabase start` runs:

`.env`:

```sh
# supabase start's database
DATABASE_URL=postgresql://postgres:postgres@127.0.0.1:54322/postgres
```

Write each migration in `supabase/migrations`. Apply it to that database with the Supabase CLI:

```sh
# a new file in supabase/migrations
supabase migration new add_notes
# the migrations not applied yet
supabase migration up
# or the whole database again, from every migration and supabase/seed.sql
supabase db reset
```

To use [Reylo Migrate](https://reylo.dev/docs/migrate) instead, start it from that database. Its migrations run on each new Supabase database:

```sh
reylo migrate init
# on a new database: the local one after supabase db reset, a branch, a project
reylo migrate deploy
```

In a project started with Reylo v0.8 or earlier, `init.sql` creates `supabase_realtime`, which every Supabase database already has. Start the project's migrations again from your development database, then record them on each other database:

```sh
mv reylo reylo-old
reylo migrate init
reylo migrate history push --url <url>
```

The new `init.sql` only makes the schema. If a new database needs rows, insert them in a new migration, and skip rows already there:

```sql
insert into plans (id, name) values (1, 'free') on conflict do nothing;
```

About the local database:

- It has Supabase's own schemas, such as `auth` and `storage`. A query that reads `auth.users` is typed as it is on your project.
- The type check reads every `.sql` file in `tsconfig.json`'s `include`, and migrations with several statements fail as queries. If `include` matches `supabase/` (such as `**/*`), add `"exclude": ["supabase"]`.

## CI

In CI, start the same database with the Supabase CLI. It applies your migrations:

`.github/workflows/ci.yml`:

```yaml
jobs:
  check:
    runs-on: ubuntu-latest
    env:
      DATABASE_URL: postgresql://postgres:postgres@127.0.0.1:54322/postgres
    steps:
      - uses: actions/checkout@v7
      - uses: supabase/setup-cli@v1
      # postgres alone, with your migrations and seed applied
      - run: supabase db start
      - uses: actions/setup-node@v7
        with: { node-version: 24 }
      - run: npm ci
      - run: npm run typecheck
      - run: npm run build
```

## Floats

Supabase's Postgres prints floats rounded, so `0.1::float8 + 0.2` comes back `0.3`. To read exact values, set `extra_float_digits` on the role you connect as:

```sql
alter role postgres set extra_float_digits = 1;
```

Once that runs:

- Connections that start after it read exact values.
- The local database rounds floats the same way. Put the statement in a migration, so it reaches your project, the local database, and CI.

## Row Level Security

Reylo runs each query as the role your client connects as. Supabase's connection strings use `postgres`, which bypasses Row Level Security. No policy filters those queries.

To run a query as a signed-in user, switch to the `authenticated` role in a transaction, and set the user's claims:

`main.ts`:

```ts
import postgres from "postgres";
import { reylo } from "reylo/adapters/postgres";
import listNotes from "./list_notes.sql";

const sql = postgres(process.env.DATABASE_URL!, { prepare: false });

const notes = await sql.begin(async (tx) => {
  await tx`set local role authenticated`;
  // auth.uid() reads the claims' sub
  const claims = JSON.stringify({ sub: userId, role: "authenticated" });
  await tx`select set_config('request.jwt.claims', ${claims}, true)`;
  return reylo(tx).run(listNotes);
});
```

`list_notes.sql`:

```sql
select id, body from notes order by created_at desc
```

A policy for `authenticated` then filters the rows:

```sql
alter table notes enable row level security;
create policy "own notes" on notes for select to authenticated
  using (user_id = auth.uid());
```
