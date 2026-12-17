# Writing custom lint rules

> Write custom SQL lint rules over Reylo's analysis output to enforce table ownership, read replicas, connection hygiene, and stable pagination.

Each JSON line from [`reylo analyze`](https://reylo.dev/docs/reylo/cli#reylo-analyze) holds what Reylo infers for one statement. A custom lint rule is a function over it:

`scripts/rules.ts`:

```ts
import type { TypeDefs } from "reylo";

type Statement = TypeDefs.StatementDescriptor & { file: string };

// Every query says what it does, which an editor shows on hover.
export function documented({ comment }: Statement): string[] {
  return comment ? [] : ["has no comment saying what it does"];
}
```

Pipe `reylo analyze` into a small runner that calls every exported rule on each statement:

`scripts/lint-queries.ts`:

```ts
import { text } from "node:stream/consumers";
import * as rules from "./rules.ts";

let failed = false;
for (const line of (await text(process.stdin)).trim().split("\n")) {
  const statement = JSON.parse(line);
  for (const problem of Object.values(rules).flatMap((rule) => rule(statement))) {
    console.error(`${statement.file}: ${problem}`);
    failed = true;
  }
}
process.exit(failed ? 1 : 0);
```

Run it against your dev database. Reylo analyzes each query without running it:

```terminal
$ reylo analyze 'queries/**/*.sql' | node scripts/lint-queries.ts
queries/billing/list_invoices.sql: sorts on no unique key, so rows that tie can move between pages
queries/jobs/claim_job.sql: leaves state on its connection, which a pooler hands to other queries
queries/jobs/set_tenant.sql: leaves state on its connection, which a pooler hands to other queries
queries/orgs/delete_org.sql: touches public.invoices, which belongs to queries/billing/
queries/reports/archive_invoices.sql: touches public.invoices, which belongs to queries/billing/
queries/reports/archive_invoices.sql: does more than read, but reports run on a replica
queries/reports/revenue.sql: touches public.invoices, which belongs to queries/billing/
queries/users/get_users.sql: has no comment saying what it does
queries/users/get_users.sql: is named get_ but returns any number of rows
```

The patterns below run against this Postgres schema and set of queries:

**View the schema and queries**

`schema.sql`:

```sql
create table orgs (id int primary key, name text not null);
create table users (id int primary key, org_id int not null references orgs on delete cascade, email text not null unique);
create table invoices (id int primary key, org_id int not null references orgs on delete cascade, cents int not null, created_at timestamptz not null default now());
```

`queries/billing/get_invoice.sql`:

```sql
-- One invoice by its id.
select id, org_id, cents from invoices where id = :id
```

`queries/billing/list_invoices.sql`:

```sql
-- An org's invoices, newest first.
select id, cents, created_at from invoices
where org_id = :org_id
order by created_at desc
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

## Patterns

Export any of these rules from `scripts/rules.ts` to enforce your own SQL conventions.

### Table ownership

Map each protected table to its owning query directory and fail closed when `capabilities.tables` is `"unknown"`. Postgres qualifies names by schema like `public.invoices`, while MySQL uses the database name like `app.invoices`. SQLite uses bare names like `invoices`:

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

The `delete_org.sql` query never names `invoices`, yet Reylo follows `on delete cascade` and reports the write:

```terminal
queries/orgs/delete_org.sql: touches public.invoices, which belongs to queries/billing/
queries/reports/archive_invoices.sql: touches public.invoices, which belongs to queries/billing/
queries/reports/revenue.sql: touches public.invoices, which belongs to queries/billing/
```

Pair this with your linter's import rules to restrict which app modules can import each owner directory.

### Read-only directories

Require queries routed to a read replica to perform plain reads with no locks or side effects:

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

A transaction pooler such as PgBouncer hands each query whichever connection is free. Flag statements that leave connection state so it cannot leak to unrelated queries:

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

A `get_` query whose filter does not guarantee a unique row fails the check:

```terminal
queries/users/get_users.sql: is named get_ but returns any number of rows
```

### Stable pagination

Require every `list_` query to sort on a unique key so tied rows cannot move between pages:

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

- **Statement metadata:** The `file` field holds the analyzed path, and `comment` holds leading SQL comments shown on hover. Statement type appears in `kind`, such as `select` or `delete`.
- **Parameters and columns:** Both `params` and `result.columns` list the name, type, and nullability of every parameter and column.
- **Cardinality, keys, and order:** The `result.cardinality` field distinguishes `one` and `at_most_one` from `many` and `none`. Unique column sets live in `result.unique`, and sorted columns live in `result.order`.
- **Table access:** Each touched table in `capabilities.tables` maps to `read`, `readlock` for locks, or `write`. Analysis follows views, foreign-key actions, and sequence defaults. A function or trigger whose body Reylo doesn't read makes it `"unknown"`.
- **Side effects:** Flags on `capabilities` mark what else a statement may do:
  - `ddl` changes the schema.
  - `transaction` begins or ends a transaction.
  - `session` leaves state on the connection.
  - `external` reaches outside the database.
- **Diagnostics:** Statement errors appear in `diagnostics`.

Built-in [`reylo lint`](https://reylo.dev/docs/reylo/cli#reylo-lint) already checks SQL errors and missing indexes, leaving custom scripts for project-specific rules.
