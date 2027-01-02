# Linting

> Check SQL files for database errors and missing indexes with reylo lint, or write custom lint rules over your schema and queries.

Run `reylo lint` to check every `.sql` statement against your dev database, for errors and missing indexes. It runs none of them, and needs no rows:

```terminal
$ reylo lint queries
✓ queries/get_user.sql

queries/latest-posts.sql:5:3 - error: column u.emial does not exist (42703)

5   u.emial
    ~~~~~~~

queries/post.sql:3:25 - error: operator does not exist: text = integer (42883)

3 join users u on u.email = p.author_id
                          ~

Found 2 errors in 2 files.

Errors  Files
     1  queries/latest-posts.sql:5
     1  queries/post.sql:3
```

## Missing indexes

Reylo also plans each statement with `EXPLAIN` to catch unindexed filters and joins on Postgres, MySQL, and SQLite:

```terminal
$ reylo lint q
q/calls_by_status.sql:1:20 - warning: Postgres reads every row of calls: no index serves its filter status = :status

1 select id, at from calls where status = :status
                     ~~~~~

✓ q/recent_calls.sql

q/workspace_calls.sql:2:6 - warning: Postgres reads every row of workspaces: no index serves its filter name = :workspace

2 from workspaces w
       ~~~~~~~~~~

✓ q/workspaces.sql

Found 2 warnings in 2 files.

Warnings  Files
       1  q/calls_by_status.sql:1
       1  q/workspace_calls.sql:2
```

After adding indexes on `calls (status)` and `workspaces (name)`:

```terminal
$ reylo lint q
✓ q/calls_by_status.sql
✓ q/recent_calls.sql
✓ q/workspace_calls.sql
✓ q/workspaces.sql

✓ No errors or missing indexes in 4 statements
```

On Postgres and SQLite, Reylo also flags writes whose foreign key check scans every row of a referencing table:

```terminal
$ reylo lint q
q/delete_user.sql:1:13 - warning: Postgres reads every row of children: no index serves its foreign key to users on user_id

1 delete from users where id = :id
              ~~~~~

Found 1 warning in q/delete_user.sql:1
```

Missing-index warnings also appear when you hover in your editor, and in generated TypeScript doc comments. They don't fail the type check. If a table is locked for more than a second, both leave the warning out.

## Watch mode and CI

Pass `--watch` to check again whenever a `.sql` file is saved, added, or removed:

```terminal
$ reylo lint queries --watch
Watching queries (checks on save, Ctrl-C to stop)

22:37:53
✓ queries/get_user.sql

queries/latest-posts.sql:5:3 - error: column u.emial does not exist (42703)

5   u.emial
    ~~~~~~~

✓ queries/post.sql

Found 1 error in queries/latest-posts.sql:5

22:37:58
✓ queries/get_user.sql
✓ queries/latest-posts.sql
✓ queries/post.sql

✓ No errors or missing indexes in 3 statements
```

Between saves, `--watch` sends nothing to the database, so an idle serverless database stays suspended. It reloads `.reylo.yaml` and `.env` when they change. It refuses to start under `CI`.

Pass files, directories, or quoted globs. Use `-` for standard input, and `--url` to target another database:

```sh
reylo lint q/calls_by_status.sql
reylo lint q
reylo lint 'q/**/*.sql'
reylo lint - < q/calls_by_status.sql
reylo lint q --watch
```

In CI, run `reylo lint` under Reylo Migrate. It lints against a shadow database with your pending migrations applied:

```sh
reylo migrate deploy --dry-run -- reylo lint queries
```

Point it at a checkout of the deployed release to catch migrations that break running code:

```sh
reylo migrate deploy --dry-run -- reylo lint live/queries
```

The command exits 0 when every statement is clean. It exits 1 on an error, a missing index, or a locked table, and 2 when it can't read the database or the input.

How `reylo lint` checks your queries:

- **Errors.** Checks every statement against the database, untyped parameters included. It reports the same diagnostics as `reylo analyze`.
- **Filters and joins.** Reports unindexed filters and joins from `EXPLAIN`, including Postgres and SQLite expression filters like `lower(name) = :name`. On SQLite, the index must have the same collation as the comparison, such as `nocase`. Unfiltered reads, `order by` sorts, `<>`, and the preserved side of an outer join aren't flagged. An `and` passes if any term is indexed. An `or` needs every branch indexed.
- **Foreign keys.** On Postgres and SQLite, a write to a referenced table is checked against the foreign keys that reference it. Keys that no write uses aren't flagged. On Postgres, the check covers `delete` and `merge`, `insert … on conflict do update`, and updates to referenced columns. It follows foreign-key actions, checks every partition, and accepts partial indexes like `where user_id is not null`. On SQLite, Reylo plans with `pragma foreign_keys = on`. MySQL's InnoDB already indexes every foreign key.
- **Empty databases.** On Postgres, Reylo plans in a transaction it rolls back, with `enable_seqscan`, partition pruning, and custom plans off. Then it checks `pg_catalog`. On MySQL, it binds typed stand-in values and checks `information_schema.statistics`. On SQLite, it reads `EXPLAIN` and `EXPLAIN QUERY PLAN` against the index pragmas.
- **Dialects.** Every dialect gets error checks. Only Postgres, MySQL, and SQLite get index checks.
- **MySQL lookups.** MySQL plans with parameter values filled in. When an earlier key lookup finds no row, MySQL stops planning and skips joined tables after it.
- **Locked tables.** Planning waits at most a second on a locked table. A statement whose table is locked is reported as an error, and `reylo lint` exits with 1.

## Custom lint rules

A custom rule is a function over what Reylo infers for one statement:

`scripts/rules.ts`:

```ts
import type { TypeDefs } from "reylo";

type Statement = TypeDefs.StatementDescriptor & { file: string };

// Every query says what it does, which an editor shows on hover.
export function documented({ comment }: Statement): string[] {
  return comment ? [] : ["has no comment saying what it does"];
}
```

A small plugin calls every rule on each of your analyzed queries:

`scripts/lint.ts`:

```ts
import { definePlugin } from "reylo";
import * as rules from "./rules.ts";

definePlugin(({ queries }) => {
  for (const { file, descriptor } of queries) {
    for (const problem of Object.values(rules).flatMap((rule) => rule({ file, ...descriptor }))) {
      console.error(`${file}: ${problem}`);
      process.exitCode = 1;
    }
  }
});
```

Start it with [`reylo run`](https://reylo.dev/docs/reylo/cli#reylo-run), which exits with the script's own code:

```terminal
$ reylo run -- node scripts/lint.ts
queries/billing/free_invoices.sql: reads public.invoices without org_id = :org_id
queries/billing/list_invoices.sql: sorts on no unique key, so rows that tie can move between pages
queries/billing/set_cents.sql: reads public.invoices without deleted_at IS NULL
queries/jobs/claim_job.sql: leaves state on its connection, which a pooler hands to other queries
queries/jobs/set_tenant.sql: leaves state on its connection, which a pooler hands to other queries
queries/orgs/delete_org.sql: touches public.invoices, which belongs to queries/billing/
queries/orgs/delete_org.sql: touches public.invoices with no read to check
queries/reports/archive_invoices.sql: touches public.invoices, which belongs to queries/billing/
queries/reports/archive_invoices.sql: does more than read, but reports run on a replica
queries/reports/revenue.sql: touches public.invoices, which belongs to queries/billing/
queries/users/get_users.sql: has no comment saying what it does
queries/users/get_users.sql: is named get_ but returns any number of rows
```

To check both in CI, chain it after `reylo lint`:

`package.json`:

```json
{
  "scripts": {
    "lint:sql": "reylo lint queries && reylo run -- node scripts/lint.ts"
  }
}
```

The patterns below run against this Postgres schema and set of queries:

**View the schema and queries**

`schema.sql`:

```sql
create table orgs (id int primary key, name text not null);
create table users (id int primary key, org_id int not null references orgs on delete cascade, email text not null unique);
create table invoices (id int primary key, org_id int not null references orgs on delete cascade, cents int not null, created_at timestamptz not null default now(), deleted_at timestamptz);
```

`queries/billing/free_invoices.sql`:

```sql
-- An org's invoices with nothing to pay.
select id, cents from invoices
where (org_id = :org_id or cents = 0) and deleted_at is null
```

`queries/billing/get_invoice.sql`:

```sql
-- One invoice by its id.
select id, org_id, cents from invoices where id = :id and org_id = :org_id and deleted_at is null
```

`queries/billing/list_invoices.sql`:

```sql
-- An org's invoices, newest first.
select id, cents, created_at from invoices
where org_id = :org_id and deleted_at is null
order by created_at desc
```

`queries/billing/set_cents.sql`:

```sql
-- Changes an invoice's amount.
update invoices set cents = :cents where id = :id and org_id = :org_id
```

`queries/jobs/claim_job.sql`:

```sql
-- Holds a job's lock until the connection closes.
select pg_advisory_lock(:job_id)
```

`queries/jobs/set_tenant.sql`:

```sql
-- Sets the org for row-level security.
select set_config('app.org_id', :org_id, false)
```

`queries/orgs/delete_org.sql`:

```sql
-- Deletes an org and everything it owns.
delete from orgs where id = :id
```

`queries/reports/archive_invoices.sql`:

```sql
-- Deletes invoices older than a year.
delete from invoices where created_at < now() - interval '1 year'
```

`queries/reports/revenue.sql`:

```sql
-- Revenue per org.
select o.id, o.name, coalesce(sum(i.cents), 0) as cents
from orgs o left join invoices i on i.org_id = o.id
group by o.id
```

`queries/users/get_users.sql`:

```sql
select id, email from users where org_id = :org_id
```

`queries/users/list_users.sql`:

```sql
-- An org's users, by email.
select id, email from users where org_id = :org_id order by email
```

### Table ownership

Map each protected table to the query directory that owns it. Fail when `capabilities.tables` is `"unknown"`. Postgres qualifies names by schema (`public.invoices`), and MySQL by database. SQLite uses bare names, spelled as in the schema:

`scripts/rules.ts`:

```ts
// The directory that owns each table.
const owners: Record<string, string> = {
  "public.invoices": "queries/billing/",
};

export function ownership({ file, capabilities }: Statement): string[] {
  const tables = capabilities?.tables ?? {};
  if (tables === "unknown") return ["may touch tables Reylo can't name"];
  return Object.keys(tables)
    .filter((table) => owners[table] && !file.startsWith(owners[table]))
    .map((table) => `touches ${table}, which belongs to ${owners[table]}`);
}
```

The `delete_org.sql` query never names `invoices`, but Reylo follows `on delete cascade` and reports the write:

```terminal
queries/orgs/delete_org.sql: touches public.invoices, which belongs to queries/billing/
queries/reports/archive_invoices.sql: touches public.invoices, which belongs to queries/billing/
queries/reports/revenue.sql: touches public.invoices, which belongs to queries/billing/
```

Pair this with your linter's import rules to restrict which app modules can import each owner directory.

### Required conditions

On Postgres, `capabilities.reads` lists each table read from the database's plan and the conditions applied to every row.

Check them to require tenant or soft-delete filters on protected tables:

`scripts/rules.ts`:

```ts
// The conditions every read of each table must keep, outside reports, which read every org.
const required: Record<string, { column: string; op: string; param?: string }[]> = {
  "public.invoices": [
    { column: "org_id", op: "=", param: "org_id" },
    { column: "deleted_at", op: "IS NULL" },
  ],
};

export function requiredConditions({ file, capabilities }: Statement): string[] {
  if (file.startsWith("queries/reports/")) return [];
  if (!capabilities) return ["has no capabilities to check"];
  const { tables, reads } = capabilities;
  if (tables === "unknown") return ["may touch tables Reylo can't name"];
  const touched = new Set([...Object.keys(tables), ...(reads ?? []).map((read) => read.table)]);
  return Object.keys(required).filter((table) => touched.has(table)).flatMap((table) => {
    const found = reads?.filter((read) => read.table === table) ?? [];
    // A table written with no read is one the statement inserts into or a foreign key could reach.
    if (!reads || (!found.length && tables[table] === "read")) return [`touches ${table} with no read to check`];
    return found.flatMap(({ conditions }) =>
      required[table]!
        .filter((want) => !conditions.some((c) => c.column === want.column && c.op === want.op && c.param === want.param))
        .map((want) => `reads ${table} without ${want.column} ${want.op}${want.param ? ` :${want.param}` : ""}`),
    );
  });
}
```

An `OR` keeps both branches in one condition, `(org_id = :org_id) OR (cents = 0)`. It compares no single column, so it won't match. An `update` on `invoices` without `deleted_at is null` fails too:

```terminal
queries/billing/free_invoices.sql: reads public.invoices without org_id = :org_id
queries/billing/set_cents.sql: reads public.invoices without deleted_at IS NULL
queries/orgs/delete_org.sql: touches public.invoices with no read to check
```

The last one deletes invoices through `on delete cascade`, which no read covers, so Reylo leaves `reads` out.

Each condition holds its `sql`. If it compares one of the table's columns, it also holds the `column`, the `op`, and the `param` or `value` it's compared with:

```json
{ "sql": "org_id = :org_id", "column": "org_id", "op": "=", "param": "org_id" }
```

What the conditions cover:

- **Carried equalities.** Postgres carries them through joins, subqueries, and views. So `join orgs o on i.org_id = o.id where o.id = :org_id` still lists `org_id = :org_id` on `invoices`.
- **Partial indexes.** The predicates of partial indexes the plan relies on appear too.
- **Row-level security.** The policies that apply to the role you analyze as appear too. Analyze as the role production connects as.

A foreign key's check isn't a read, so an insert that points at another org's invoice passes the rule. To keep it in its org, use a composite key, such as `foreign key (org_id, invoice_id) references invoices (org_id, id)`.

### Read-only directories

Require queries for a read replica to be plain reads, with no locks or side effects:

`scripts/rules.ts`:

```ts
// Reports run on a read replica.
export function readOnlyReports({ file, capabilities: c }: Statement): string[] {
  if (!file.startsWith("queries/reports/")) return [];
  const reads = c !== undefined && c.tables !== "unknown" && Object.values(c.tables).every((access) => access === "read");
  return reads && !c.ddl && !c.transaction && !c.session && !c.external ? [] : ["does more than read, but reports run on a replica"];
}
```

Any write or row lock under `queries/reports/` fails the rule:

```terminal
queries/reports/archive_invoices.sql: does more than read, but reports run on a replica
```

### Connection state

A transaction pooler such as PgBouncer hands each query whichever connection is free. Flag statements that leave state on the connection, so it can't leak to other queries:

`scripts/rules.ts`:

```ts
// A pooler gives each query whichever connection is free.
export function noConnectionState({ capabilities }: Statement): string[] {
  return capabilities?.session ? ["leaves state on its connection, which a pooler hands to other queries"] : [];
}
```

Session locks, temp tables, and `SET` or `set_config(…, false)` all set `capabilities.session`. So do `PREPARE` and `LISTEN`:

```terminal
queries/jobs/claim_job.sql: leaves state on its connection, which a pooler hands to other queries
queries/jobs/set_tenant.sql: leaves state on its connection, which a pooler hands to other queries
```

### Tables without a tenant

A rule can check your schema too. Require an `org_id` on every table but `orgs` itself:

`scripts/lint.ts`:

```ts
definePlugin(({ schema }) => {
  for (const table of schema.tables) {
    if (table.kind === "table" && table.name !== "orgs" && !table.columns.some((column) => column.name === "org_id")) {
      console.error(`table ${table.name} has no org_id`);
      process.exitCode = 1;
    }
  }
});
```

Each table lists its columns, keys, indexes, and policies ([`SchemaDescriptor`](https://reylo.dev/docs/protocol#schemadescriptor)).

### Names that match cardinality

Check file prefixes against `result.cardinality` so `get_` queries return at most one row and `list_` queries return many:

`scripts/rules.ts`:

```ts
// get_ returns one row at most, and list_ any number.
export function namesMatchCardinality({ file, result }: Statement): string[] {
  const name = file.split("/").at(-1)!;
  if (name.startsWith("get_") && result.cardinality === "many") return ["is named get_ but returns any number of rows"];
  if (name.startsWith("list_") && result.cardinality !== "many") return ["is named list_ but returns one row at most"];
  return [];
}
```

A `get_` query whose filter doesn't guarantee a unique row fails the check:

```terminal
queries/users/get_users.sql: is named get_ but returns any number of rows
```

### Stable pagination

Require every `list_` query to sort on a unique key, so tied rows can't move between pages:

`scripts/rules.ts`:

```ts
// A list sorts on a unique key, or rows that tie can move between pages.
export function stablePages({ file, result }: Statement): string[] {
  if (!file.split("/").at(-1)!.startsWith("list_")) return [];
  const sorted = new Set(result.order?.map((key) => key.column));
  const total = result.unique?.some((key) => key.every((column) => sorted.has(column)));
  return total ? [] : ["sorts on no unique key, so rows that tie can move between pages"];
}
```

Two invoices can share a `created_at`, so the invoice list fails:

```terminal
queries/billing/list_invoices.sql: sorts on no unique key, so rows that tie can move between pages
```

Sorting by `created_at desc, id desc` puts `id` into `result.order` and satisfies the rule.

## What a rule can read

Each JSON descriptor conforms to [Reylo Type Defs](https://reylo.dev/docs/typedefs) and exposes these fields:

- **Statement metadata:** The `file` field is the analyzed path. The `comment` field holds the leading SQL comments shown on hover. The `kind` field is the type of statement, such as `select` or `delete`.
- **Parameters and columns:** Both `params` and `result.columns` list the name, type, and nullability of every parameter and column.
- **Cardinality, keys, and order:** The `result.cardinality` field is `one`, `at_most_one`, `many`, or `none`. Sets of unique columns are in `result.unique`, and sorted columns in `result.order`.
- **Table access:** Each table the statement touches is in `capabilities.tables`, as `read`, `readlock` for locks, or `write`. Analysis follows views, foreign-key actions, and sequence defaults. If Reylo doesn't read a function's or a trigger's body, `capabilities.tables` is `"unknown"`.
- **Read conditions:** On Postgres, `capabilities.reads` lists each read of a table in the plan, as `{ table, conditions }`. A table can appear more than once. Each condition applies to every row of that read, including join equalities and partial-index predicates. It gives its `sql`, with its `column`, `op`, and `param` or `value`. The JavaScript `analyze()` leaves the field out. It's absent on other databases, when no plan is made, beside `"unknown"` tables, and when a foreign key's action may change rows.
- **Side effects:** Flags on `capabilities` mark what else a statement may do:
  - `ddl` changes the schema.
  - `transaction` begins or ends a transaction.
  - `session` leaves state on the connection.
  - `external` reaches outside the database.
- **Diagnostics:** Statement errors appear in `diagnostics`.
