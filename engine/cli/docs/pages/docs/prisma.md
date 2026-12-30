# Reylo vs. Prisma

> Compare Reylo with Prisma Client and Prisma Migrate, then adopt Reylo alongside Prisma or move your queries and migrations incrementally.

Prisma generates types from a schema file, while [Reylo](https://reylo.dev/) skips codegen and types `.sql` files directly. See [all comparisons](https://reylo.dev/docs/compare):

| Capability | Reylo | Prisma 8 | Prisma 7 |
| --- | --- | --- | --- |
| Schema & codegen | Plain SQL + zero codegen (TypeScript 7.1 content mapper) | `contract.prisma` + `prisma contract emit` after schema edits | `schema.prisma` + `prisma generate` after schema edits |
| Query surface | Full SQL dialect (CTEs, window functions, `LATERAL`, `CHECK` enums, `RETURNING`) | Model API and typed SQL builder; no TypedSQL, so CTEs, unions, and window functions are raw SQL with types you write by hand | Client query API; raw `$queryRaw` loses inference, TypedSQL requires separate codegen |
| Nested relations | One SQL round trip with structurally typed `jsonb_agg` / `jsonb_build_object` | One SQL round trip, typed, via `.include()` | Extra round trips or `JOIN` client translation via `include` |
| JSON columns | Typed and validated directly from `CHECK` JSON Schema constraints, unions included; filter on any field | `type` blocks, typed and enforced by a generated `CHECK`; unions need an extension, and fields can't be filtered on | Untyped `JsonValue` unless cast manually |
| Migrations | [Reylo Migrate](https://reylo.dev/docs/migrate): diffs views, functions, triggers, RLS, partial/expression indexes, and non-blocking Postgres DDL | Tables, checks, RLS, and partial/expression indexes; manual SQL for views, functions, and triggers; no concurrent indexes | Prisma Migrate: tables and basic indexes; manual SQL for views, triggers, RLS, and concurrent indexes |

## Migrating from Prisma

Run a database driver alongside Prisma Client to migrate to [Reylo](https://reylo.dev/) without a full rewrite. Follow these steps in order:

1. **Install Reylo alongside Prisma Client.** Open a native driver pool against the same `DATABASE_URL` ([Setup](https://reylo.dev/docs/prisma#setup)).
2. **Move Prisma-only schema rules into SQL.** Retype `timestamp(3)` columns and add SQL defaults and triggers before converting writes ([Schema](https://reylo.dev/docs/prisma#schema)).
3. **Convert queries into `.sql` files incrementally.** Replace Prisma Client calls route by route. Move every call inside one `$transaction` together ([Queries](https://reylo.dev/docs/prisma#queries)).
4. **Choose your migration workflow.** Keep Prisma Migrate during the move, or baseline [Reylo Migrate](https://reylo.dev/docs/prisma#migrations) with `reylo migrate init` and `reylo migrate history push`.
5. **Update CI and production builds.** Run migrations before every type check and build ([Deployment](https://reylo.dev/docs/prisma#deployment)).
6. **Remove Prisma once no files import it.** Audit [Subtle differences](https://reylo.dev/docs/prisma#subtle-differences), delete `@prisma/client` and `schema.prisma`, and drop `_prisma_migrations`.

These steps use Prisma 7's names. On Prisma 8, use:

| Prisma 7 | Prisma 8 |
| --- | --- |
| `@prisma/client`, `schema.prisma` | `@prisma/orm-postgres`, `contract.prisma` |
| `findUnique`, `findFirst` | `first` |
| `findMany` | `all` |
| `update`, `delete` | `updateFirst`, `deleteFirst` |
| `prisma generate` | `prisma contract emit` |
| `prisma migrate deploy` | `prisma db migrate` |
| `prisma migrate dev --create-only` | `prisma migration plan`, then edit its `migration.ts` |
| `_prisma_migrations` | The `prisma` schema |

Write a query in a `.sql` file, import it, and run it against the same `DATABASE_URL`:

`main.ts`:

```ts
import pg from "pg";
import getUser from "./get_user.sql";

const db = new pg.Pool({ connectionString: process.env.DATABASE_URL! });
const user = await getUser.run(db, { id: "u_1" });
//    ^? const user: {
//           id: Id<string, "public.users.id">;
//           email: string;
//           name: string | null;
//       } | null
```

`get_user.sql`:

```sql
select id, email, name
from users
where id = :id
```

```sql
create table users (
  id text primary key default gen_random_uuid()::text,
  email text not null unique,
  name text,
  "createdAt" timestamptz not null default now(),
  "updatedAt" timestamptz not null default now()
);

create table posts (
  id text primary key default gen_random_uuid()::text,
  "authorId" text not null references users (id),
  title text not null,
  published boolean not null default false,
  "createdAt" timestamptz not null default now()
);
```

## Setup

Install [Reylo](https://reylo.dev/docs/typescript#setup) alongside Prisma Client and open a driver pool against the same database.

If you convert queries with a coding agent, install Reylo's skills:

```sh
npx skills add https://github.com/reylosql/reylo/tree/release --skill reylo --skill reylo-migrate
```

With `pg`, attach an `error` listener to the pool and to each transaction client. Prisma's adapter attached both for you, and without them Node exits when an idle connection drops:

`db.ts`:

```ts
import pg from "pg";

export const db = new pg.Pool({ connectionString: process.env.DATABASE_URL! });
db.on("error", (err) => {
  console.warn(`database connection lost: ${err.message}`);
});
```

Give any folder skipped by `tsconfig.json` its own `tsconfig` so its `.sql` imports are type-checked.

## Queries

Each Prisma Client call becomes a `.sql` file that runs in one round trip. Reylo infers its parameters, columns and cardinality from your live database.

### Single rows and cardinality

Reylo infers each statement's [cardinality](https://reylo.dev/docs?example=unique-keys#inference) from primary keys, unique constraints and `returning` clauses:

| Prisma 7 | SQL | Reylo `.run()` |
| --- | --- | --- |
| `findUnique`, `findFirst` | `select … where id = :id` | `Row \| null` |
| `findUniqueOrThrow`, `findFirstOrThrow` | Same `select`, then check for `null` | `Row \| null` |
| `create`, `upsert` | `insert … returning …` | `Row` |
| `update`, `delete` by key | `update` / `delete … where id = :id returning …` | `Row \| null` (no P2025 throw) |
| `findMany`, or a non-key write | `select` / `update … returning` | `Row[]` (or `void` without `returning`) |

A key write with `returning` keeps its single-row cardinality, even when reusing a parameter:

Postgres:

```sql
update posts
set title = :title
where id = :id and title <> :title
returning id
```

```ts
// Params
{ title: string; id: Id<string, "public.posts.id"> }
// Returns
{ id: Id<string, "public.posts.id"> } | null
```

### Nested relations

Prisma 7 sends an extra round trip per level of `include`. In SQL, as in Prisma 8, one statement fetches the parent and its children:

**Prisma 7**:

```ts
const author = await prisma.user.findUnique({
  where: { id },
  include: { posts: { orderBy: { createdAt: "desc" } } },
});
```

As a Reylo query ([Nested fetching](https://reylo.dev/docs?example=nested-fetching#inference)):

Postgres:

```sql
select
  u.id,
  u.name,
  (
    select coalesce(jsonb_agg(jsonb_build_object(
      'id', p.id,
      'title', p.title
    ) order by p."createdAt" desc), '[]')
    from posts p
    where p."authorId" = u.id
  ) as posts
from users u
where u.id = :id
```

```ts
// Params
{ id: Id<string, "public.users.id"> }
// Returns
{
  id: Id<string, "public.users.id">;
  name: string | null;
  posts: { id: string; title: string }[];
} | null
```

### Counts and aggregates

Combine multiple `count()` and `aggregate()` calls into scalar subqueries in one `select` with no `from`:

**Prisma 7**:

```ts
const [newUsers, newPosts, drafts] = await Promise.all([
  prisma.user.count({ where: { createdAt: { gte: since } } }),
  prisma.post.count({ where: { createdAt: { gte: since } } }),
  prisma.post.count({ where: { published: false } }),
]);
```

As one Reylo query:

Postgres:

```sql
with input as (
  select :since::timestamptz as since
)
select
  (select count(*)::int from users u, input
    where u."createdAt" >= input.since) as "newUsers",
  (select count(*)::int from posts p, input
    where p."createdAt" >= input.since) as "newPosts",
  (select count(*)::int from posts where not published) as drafts
```

```ts
// Params
{ since: string }
// Returns
{ newUsers: number; newPosts: number; drafts: number }
```

Cast `count(*)` to `::int` for a `number` instead of a `bigint`. For a display `Decimal` sum, use `coalesce(sum(x), 0)::float8`.

### Dynamic filters and text search

Pass optional `where` filters as one typed JSON parameter ([Dynamic filtering](https://reylo.dev/docs/typescript/dynamic-queries)). Unlike Prisma 7's `startsWith`, Postgres's `starts_with()` treats `_` and `%` literally instead of as wildcards:

**Prisma 7**:

```ts
const users = await prisma.user.findMany({
  where: {
    ...(email && { email: { startsWith: email } }),
    ...(name && { name: { contains: name } }),
  },
});
```

As a Reylo query:

Postgres:

```sql
with input as (
  select f ->> 'email' as email, f ->> 'name' as name
  from (select :filters::jsonb('{
    "type": "object",
    "properties": {
      "email": { "type": "string" },
      "name": { "type": "string" }
    },
    "additionalProperties": false
  }') as f) as f
)
select u.id, u.email, u.name
from users u, input
where (input.email is null or starts_with(u.email, input.email))
  and (input.name is null or strpos(u.name, input.name) > 0)
```

```ts
// Params
{ filters: { email?: string; name?: string } }
// Returns
{
  id: Id<string, "public.users.id">;
  email: string;
  name: string | null;
}[]
```

### Partial updates and writes

To update only the fields a request sends, merge a JSON patch with `jsonb_populate_record()`. Missing keys keep their current value, and `null` clears them:

Postgres:

```sql
with input as (
  select :patch::jsonb('{
    "type": "object",
    "properties": {
      "name": { "type": ["string", "null"] },
      "email": { "type": "string" }
    },
    "additionalProperties": false
  }') as patch
)
update users u
set (name, email) = (
  select p.name, p.email
  from input, jsonb_populate_record(u, input.patch) p
)
where u.id = :id
returning u.id, u.name, u.email
```

```ts
// Params
{
  patch: { name?: string | null; email?: string };
  id: Id<string, "public.users.id">;
}
// Returns
{
  id: Id<string, "public.users.id">;
  name: string | null;
  email: string;
} | null
```

For one optional field, use [a nullable parameter](https://reylo.dev/docs/typescript/inference#nullable-parameters) with `coalesce(:name::nullable(text), name)`. For `createMany` or batched upserts, unpack a JSON array with `jsonb_to_recordset()` for [bulk inserts](https://reylo.dev/docs/typescript/inference#bulk-inserts).

### Quick reference

Other Prisma 7 patterns and their SQL equivalents:

| Prisma 7 | Reylo |
| --- | --- |
| `mode: "insensitive"` | `lower(email) = lower(:email)` |
| `in: ids` | `id = any(:ids::text[])` ([Filtering by a list](https://reylo.dev/docs?example=filtering-by-a-list#inference)) |
| Follow-up `findFirst` per row | `left join lateral (… order by … limit 1)` in the same statement |
| `upsert` | `insert … on conflict (id) do update … returning …` |
| `updateMany` filling empty columns | `set c = coalesce(c, :new) where c is null` ([Recipes](https://reylo.dev/docs/postgres#recipes)) |
| `deleteMany` with a relation filter | `delete … using` the related table |
| Shared filter object (`{ not: "draft" }`) | Repeat the condition in each query, or create a view |
| Catching `P2002` or `P2034` | [`.try()`](https://reylo.dev/docs/typescript/api#try) and the error's `code` |
| `$transaction` | A transaction of your driver ([`.run()`](https://reylo.dev/docs/typescript/api#run)); no `timeout`/`maxWait` equivalent |
| `$Enums.X` and model types | `import type { Row, Params } from "./query.sql"` ([enum labels recipe](https://reylo.dev/docs/postgres#recipes)) |
| `omit` on the client | Name columns explicitly instead of `select *` |
| `${json}::jsonb` serialized text | `:json::text::jsonb` ([What a parameter takes](https://reylo.dev/docs/postgres#what-a-parameter-takes)) |
| `$queryRaw` with `Prisma.sql` fragments | A `with` query in one file, or a view or function |
| Dynamic table or column name | Your driver's `query()` (untyped; `pg` returns `Date` and reads `timestamp` locally) |

On Prisma 7, queries on your `pg` pool run outside Prisma's `$transaction`, so convert every call in a transaction together. Prisma 8 takes a `pg` client, so both can share one transaction:

**Prisma 8**:

```ts
const client = await pool.connect();
try {
  await client.query("begin");
  const prisma = postgres({ contract, pg: client });
  const user = await prisma.orm.public.User.create({ email: "ada@example.com" });
  const row = await getUser.run(client, { id: user.id });
  await client.query("commit");
} catch (error) {
  await client.query("rollback");
  throw error;
} finally {
  client.release();
}
```

## Schema

Prisma 7 enforces four behaviors in JavaScript that Postgres never sees, and Prisma 8 enforces two of them there. Move each one into SQL before converting writes that depend on it:

| Prisma 7 | Prisma 8 | In `schema.sql` |
| --- | --- | --- |
| `DateTime`, a UTC `timestamp(3)` | Already `timestamptz` | `timestamptz` |
| `@default(cuid())` or `uuid()` | `@onCreate(cuid(2))` or `uuid()` | `default gen_random_uuid()::text` |
| `@updatedAt` | `temporal.UpdatedAt` | `default now()`, plus a `BEFORE UPDATE` trigger |
| `String[]`, with no `NULL` elements | Already `not null`, with a `check` | `not null` plus a `check` ([Text arrays](https://reylo.dev/docs/prisma#text-arrays)) |

Reylo reads the `check` of a Prisma 8 `type` block as untyped JSON. To keep the column typed, replace it with a [JSON Schema `check`](https://reylo.dev/docs/postgres#json).

### Timestamps

Prisma 7's `DateTime` creates a `timestamp(3)` column with no time zone. Reylo returns it without a zone, such as `"2026-10-30T09:00:00.123000"`, which `new Date()` parses in the machine's local zone.

Retype each `timestamp(3)` column to plain `timestamptz`, one table per migration. Reylo then returns UTC strings ending in `"Z"`:

`reylo/schema.sql`:

```sql
create table users (
  -- ...
  "createdAt" timestamp(3) without time zone default current_timestamp not null, -- [!code --]
  "updatedAt" timestamp(3) without time zone not null, -- [!code --]
  "createdAt" timestamptz default current_timestamp not null, -- [!code ++]
  "updatedAt" timestamptz not null, -- [!code ++]
  -- ...
);
```

Generate the migration with `--blocking`:

```terminal
$ reylo migrate new users_timestamptz --blocking
```

Then put the session in UTC at the top of the generated file:

`20261126052958_users_timestamptz.sql`:

```sql
set time zone 'UTC'; -- [!code ++]
alter table users alter column "createdAt" drop default;
alter table users alter column "createdAt" type timestamp with time zone;
alter table users alter column "createdAt" set default current_timestamp;
alter table users alter column "updatedAt" type timestamp with time zone;
```

Details of this migration:

- **In UTC, no value moves and no row is rewritten.** Postgres converts `timestamp` in the session zone, which matches the UTC values Prisma wrote.
- **Use plain `timestamptz`.** Using `timestamptz(3)` forces a full table rewrite.
- **Alter one table per migration.** Altering several tables in one transaction holds locks across all of them and can deadlock live writes.
- **Indexes on the column rebuild under a lock.** Setting `set maintenance_work_mem = '256MB'` beforehand speeds up index rebuilds on large tables.

### Update triggers

Replace `@updatedAt` with a `BEFORE UPDATE` trigger on each table in `schema.sql`:

`reylo/schema.sql`:

```sql
create function set_updated_at() returns trigger language plpgsql as $$
begin
  if new."updatedAt" is not distinct from old."updatedAt" then
    new."updatedAt" := current_timestamp;
  end if;
  return new;
end $$;

create trigger set_updated_at before update on users
  for each row execute function set_updated_at();
```

Explicit updates to `"updatedAt"` keep the value they pass. Always return `new`, since a `BEFORE` trigger that can return `null` makes single-row upserts nullable.

If a backfill must leave `"updatedAt"` unchanged, return early on a session setting and run `set local app.keep_updated_at = 'on'` before the rewrite:

```sql
if current_setting('app.keep_updated_at', true) = 'on' then return new; end if;
```

### Text arrays

Prisma 7 treats `String[]` as non-null and throws on `NULL` elements, while its Postgres column allows both. If only one query reads the column, `coalesce(tags, '{}')` avoids backfilling the whole table.

To enforce non-null arrays in Postgres, create an empty data migration for the backfill first:

```terminal
$ reylo migrate new fill_tags
✓ Wrote reylo/migrations/20261126053028_fill_tags.sql
» Empty file for data changes (reylo/schema.sql has nothing new)
```

Write the backfill into it:

`20261126053028_fill_tags.sql`:

```sql
update users set tags = coalesce(array_remove(tags, null), '{}')
where tags is null or array_position(tags, null) is not null;
```

Then declare `not null` and the element check in `schema.sql`:

`reylo/schema.sql`:

```sql
create table users (
  -- ...
  tags text[], -- [!code --]
  tags text[] not null, -- [!code ++]
  constraint users_tags_no_nulls check (array_position(tags, null) is null), -- [!code ++]
  -- ...
);
```

Reylo Migrate splits the migration in two so neither blocks writes while validating rows:

```terminal
$ reylo migrate new tags_not_null
✓ Wrote reylo/migrations/20261126053029_tags_not_null.sql
✓ Wrote reylo/migrations/20261126053030_tags_not_null_2.sql
  ~ changed column users.tags
  + added constraint users_tags_no_nulls on users
```

## Migrations

Reylo types queries against any migrated database, so you can move to [Reylo Migrate](https://reylo.dev/docs/migrate) or keep Prisma Migrate.

### Moving to Reylo Migrate

Start from a database Prisma migrated, then record the baseline on production:

```terminal
# write schema.sql and init.sql from a database Prisma migrated
$ reylo migrate init

# record init.sql as run on production, running nothing
$ reylo migrate history push --url $PROD_URL
```

Run `history push` on staging and every other database too. It refuses any database whose schema differs from `init.sql` and skips `_prisma_migrations` automatically.

Then retire Prisma Migrate:

- **Delete `prisma/migrations`** (`migrations` on Prisma 8) and remove Prisma's migrate command from CI and deploy scripts.
- **Keep `schema.prisma` in step** while Prisma Client still runs by running `prisma db pull` and `prisma generate` after migrations. On Prisma 8, edit `contract.prisma`, then run `prisma contract emit` and `prisma db sign`.
- **Drop `_prisma_migrations`** on each database once nothing reads it (`drop table if exists _prisma_migrations;`).

Prisma 8 keeps its own tables in a `prisma` schema, which `reylo migrate init` writes into `schema.sql`. Once nothing reads them, delete that schema from the file and generate the migration that drops it:

```terminal
$ reylo migrate new drop_prisma --drop prisma.config,prisma.contract,prisma.ledger,prisma.signatures
✓ Wrote reylo/migrations/20261228172655_drop_prisma.sql
  - dropped schema prisma
  - dropped sequence prisma.ledger_id_seq
  - dropped table prisma.config
  - dropped table prisma.contract
  - dropped table prisma.ledger
  - dropped table prisma.signatures
```

### Keeping Prisma Migrate

On Prisma 7, keep `schema.prisma` and run `prisma migrate deploy` anywhere a workflow runs `reylo migrate deploy`:

- **Declare schema fixes in `schema.prisma`.** Use `@db.Timestamptz` for timestamps and `@default(dbgenerated("(gen_random_uuid())::text"))` for generated ids, written as Postgres prints it so drift checks pass.
- **Write triggers, checks and `set time zone 'UTC';` by hand** with `prisma migrate dev --create-only`.

Add a CI check so new `DateTime` fields don't slip in without `@db.Timestamptz`:

```sh
! grep -nE '^[[:space:]]+[[:alnum:]_]+[[:space:]]+DateTime\??([[:space:]]|$)' \
  prisma/schema.prisma | grep -v '@db.Timestamptz'
```

On Prisma 8, keep `contract.prisma` and run `prisma db migrate` instead:

- **Declare schema fixes in `contract.prisma`.** Write generated ids as ``@default(sql`(gen_random_uuid())::text`)`` and checks as `@@check`. New `DateTime` fields are already `timestamptz`.
- **Write triggers by hand** as `rawSql` operations in the `migration.ts` that `prisma migration plan` creates.

## Deployment

Every environment that type-checks or builds needs a migrated database.

In [CI](https://reylo.dev/docs/deployment), start Postgres and apply migrations before running `tsc --noEmit --runExternalCode`. On build-before-deploy hosts like [Vercel](https://reylo.dev/docs/vercel), run the build inside a dry run of the deploy:

`package.json`:

```json
{
  "scripts": {
    "vercel-build": "reylo migrate deploy --dry-run -- next build && reylo migrate deploy"
  }
}
```

Both the type check and Reylo Migrate read [`direct_url`](https://reylo.dev/docs/configuration#direct_url) from `.reylo.yaml`:

`.reylo.yaml`:

```yaml
direct_url: ${DATABASE_URL_UNPOOLED}
```

With Prisma Migrate on a [build-before-migrate host](https://reylo.dev/docs/deployment#build-before-migrate), migrate a temporary database and point `direct_url` at it. Because built queries keep the types they compiled against, add new columns before dropping or retyping old ones. On Postgres, a retyped column triggers a `REYLO_COLUMN_RETYPED` warning and sets `changed` on [`reylo:query`](https://reylo.dev/docs/typescript/observability#schema-drift).

## Subtle differences

TypeScript can't catch these runtime differences, so audit converted code for each one:

| Pattern | What to watch for |
| --- | --- |
| Comparing timestamps as strings | Reylo returns 6-digit UTC strings, while `toISOString()` writes 3 digits and misorders against them. Compare `Date.parse()` or sort in SQL |
| Passing timestamps through `Date` | Postgres keeps microseconds, so rounding through `Date` breaks `> :since` cursors. Pass back the string `.run()` returned |
| Timestamps inside JSON | A `timestamptz` inside `jsonb_build_object()` uses the session offset, while columns end in `"Z"`. Compare `Date.parse()` or sort in SQL |
| Sorting an enum column | An enum sorts by declaration order, while `::text` sorts alphabetically. Keep or add `::text` intentionally |
| Truthy check on array results | Writing `if (!rows)` on `Row[]` compiles and is always false. Check `rows.length === 0` or enable `no-unnecessary-condition` |
| `Promise.all()` in a transaction | Where Prisma 7 queued parallel calls, `pg` warns on concurrent queries on one client (`pg` 9 refuses them). Combine into one statement or `await` in turn |
| Catching database errors | Prisma 7 throws `PrismaClientKnownRequestError` with codes like `"P2002"`, and Prisma 8 puts `"23505"` in `sqlState`. Reylo's `.run()` throws the driver's own error, with `"23505"` in `code` on `pg`. Checks for Prisma's fields stop matching; inspect the driver error directly or use [`.try()`](https://reylo.dev/docs/typescript/api#try) for uniform error fields |
