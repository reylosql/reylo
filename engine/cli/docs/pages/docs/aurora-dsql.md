# Aurora DSQL (preview)

> Use Reylo with Amazon Aurora DSQL. Covers IAM login tokens, typing queries against a cluster, pg with a token for each connection, and migrations under DSQL's limits.

Aurora DSQL is Postgres 16, so everything on the [Postgres](https://reylo.dev/docs/postgres) page applies to its queries.

| | |
| --- | --- |
| Dialect | Postgres |
| The type check reads | The cluster's endpoint, signed in as `admin` with your AWS credentials |
| Queries run on | `pg`, or any [Postgres driver](https://reylo.dev/docs/postgres#drivers), with an IAM token for each connection |
| Migrations | One DDL statement per file, asynchronous index builds and constraint validation, and a shadow cluster for each check |
| Not supported | Enums, extensions, arrays in columns, `serial`, row-level security, partitions, `truncate`, event triggers |

```sql
create table users (
  id uuid primary key default gen_random_uuid(),
  email text not null,
  profile jsonb
);
```

## Connection strings

Put the cluster's endpoint in `DATABASE_URL`, with no password:

`.env`:

```sh
DATABASE_URL=postgres://abc123.dsql.us-east-1.on.aws/postgres
```

What Reylo does with it:

- It signs a login token for each connection, with the AWS credentials of your environment, profile, or SSO session.
- It signs in as `admin` unless the URL names another role. Any other role signs with `DbConnect`, so its IAM policy needs that action.
- It checks the cluster's certificate. DSQL only takes TLS.
- If the URL has a password, Reylo sends it as it is. Use a token you generated.

To use a profile, set `AWS_PROFILE`:

**Terminal**:

```sh
AWS_PROFILE=dev reylo analyze queries
```

Reylo reads SSO and assumed-role profiles through the AWS CLI. Install it to use those.

## Running queries

Pass a `pg` pool whose password is a function, so each new connection signs a fresh token:

`main.ts`:

```ts
import { DsqlSigner } from "@aws-sdk/dsql-signer";
import pg from "pg";
import { reylo } from "reylo/adapters/pg";
import getUser from "./get_user.sql";

const hostname = "abc123.dsql.us-east-1.on.aws";
const signer = new DsqlSigner({ hostname, region: "us-east-1" });

const db = reylo(new pg.Pool({
  host: hostname,
  user: "admin",
  database: "postgres",
  ssl: true,
  password: () => signer.getDbConnectAdminAuthToken(),
}));

const user = await db.run(getUser, { id });
```

`get_user.sql`:

```sql
select id, email, profile
from users
where id = :id
```

DSQL closes a connection after an hour. The pool then opens another with a new token.

## Transactions

DSQL's transactions are optimistic. If two conflict, one fails at its `commit` with SQLSTATE `40001`. Retry it:

`main.ts`:

```ts
for (let attempt = 1; ; attempt++) {
  try {
    await db.transaction((tx) => tx.run(moveCredits, { from, to, amount }));
    break;
  } catch (error) {
    if (error.code !== "40001" || attempt === 5) throw error;
  }
}
```

A transaction can change at most 3,000 rows. Split a larger write into batches.

Nested transactions and `tx.try()` work as on Postgres. A [migration](https://reylo.dev/docs/aurora-dsql#migrations) can't use savepoints, because Reylo manages its transactions.

## Migrations

On a DSQL endpoint, Reylo Migrate follows its rules:

- **One DDL statement per file.** DSQL runs one in a transaction, with no row changed beside it. The `reylo migrate new` command writes a file for each.
- **Indexes** are built with `create index async`. Each deploy waits for the build before it goes on. A failed build fails the migration.
- **Checks and foreign keys** on an existing table are added with `not valid`. A separate migration then runs `alter table async … validate constraint`, unless the schema specifies `not valid`. If an existing row violates the constraint, the validation fails. The constraint still applies to new writes.
- **A column with a default** is added bare, and its default set after. Rows already in the table keep null, and the migration says so.
- **A changed trigger** is replaced in place. Some changes take several files, such as renaming a trigger, or changing its function with it. Until the last file runs, a write may get neither the old behavior nor the new. A comment in the first file names the table.
- **One run uses a database at a time.** Each command that changes the schema or its history writes a row in `__reylo_migrations_lock`, and deletes it when the run ends. A second run started meanwhile is refused at once.

Write an index this way in `schema.sql` too:

```sql
create table posts (
  id uuid primary key default gen_random_uuid(),
  author_id uuid not null references users (id),
  title text not null
);

create index async posts_author_idx on posts (author_id);
```

If a `schema.sql` or a migration holds something DSQL doesn't run, Reylo refuses it before anything changes:

```terminal
$ reylo migrate new add_events
✗ reylo/schema.sql holds a statement Aurora DSQL doesn't run
    create table events (id serial primary key, tags text[])
  DSQL has no serial: its sequences are made with an explicit cache.
  Write instead:
    bigint generated by default as identity (cache 1) primary key
  DSQL stores no array in a column (text[]): a jsonb column, or a table of one row per element, holds the elements.

Nothing was changed.
```

A run started while another is using the database is refused:

```terminal
$ reylo migrate deploy
✗ Another reylo migrate run is using this database
  It started at 2026-12-07 10:42:13 UTC on ci-runner-7 (process 4121) and hasn't finished.
  Try again once it finishes.
  If it was interrupted and nothing else is running, free the database:
    reylo migrate release --url <url>

Nothing was changed.
```

A killed run, such as a crash, a Ctrl-C, or a cancelled CI job, leaves its row behind. There's no automatic timeout, so a slow run can never overlap the next. Once nothing else is running, free the database with [`reylo migrate release`](https://reylo.dev/docs/migrate/cli#release):

```terminal
$ reylo migrate release
✓ Released this database from the run started at 2026-12-07 10:42:13 UTC on ci-runner-7 (process 4121)
```

Reylo leaves `__reylo_migrations_lock` out of your schema, along with the migration history table.

## Shadow clusters

A DSQL cluster holds one database, so each [shadow database](https://reylo.dev/docs/migrate/cli#configuration) is a cluster of its own. Reylo creates it in your cluster's region, tags it `reylo=shadow`, and deletes it when the command ends. It also creates your cluster's roles on it before migrations run.

What shadow clusters need:

- **Permissions.** Your AWS role needs `dsql:CreateCluster`, `dsql:GetCluster`, `dsql:TagResource`, and `dsql:DeleteCluster`.
- **Time.** Each command makes two or three clusters, and builds each `async` index in each. So `reylo migrate new` and `dev` take about two minutes. On Postgres, they take seconds.
- **Quota.** Clusters count against your region's quota, 20 by default.

Deploys and status checks make no shadow. A deploy role only needs `dsql:DbConnectAdmin` ([IAM policies](https://reylo.dev/docs/aurora-dsql#iam-policies)).

Introspection writes the schema as Reylo's own SQL, checked on a shadow cluster. It can't fall back on `pg_dump`, which DSQL refuses.

## IAM policies

Two identities use a cluster, each with its own policy. Replace the placeholders with your region, account, and cluster:

**Deploy**:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "dsql:DbConnectAdmin",
      "Resource": "arn:aws:dsql:<region>:<account-id>:cluster/<cluster-id>"
    }
  ]
}
```

**Application**:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "dsql:DbConnect",
      "Resource": "arn:aws:dsql:<region>:<account-id>:cluster/<cluster-id>"
    }
  ]
}
```

Use the deploy policy for a pipeline that runs `reylo migrate deploy` and `status`. Use the application policy for the role your code runs as. It signs in as a database role.

## Database roles

Each IAM role of an application maps to a database role. An administrator creates it, outside the migrations:

```sql
create role app_read with login;
aws iam grant app_read to 'arn:aws:iam::<account-id>:role/<application-role>';
```

Its grants go in a migration, as on any Postgres. Each shadow cluster gets your cluster's roles before the migrations run:

`20261207120000_app_read.sql`:

```sql
grant select on users to app_read;
```

## Limits

DSQL refuses these. So does Reylo Migrate, before any change:

| Refused | Write instead |
| --- | --- |
| `serial`, `bigserial` | `bigint generated by default as identity (cache 1)` |
| A sequence without `cache` | `cache 1`, or `cache 65536` and more |
| `create index`, `concurrently` | `create index async` |
| `add column` with a default, `not null`, a key, or a check | `add column` bare, then `set default` in a file of its own |
| `add constraint … foreign key` or `check` | Add it `not valid`, then `alter table async … validate constraint` |
| `alter column … type` | A new column. Copy the values over, then drop the old one |
| Arrays, ranges, geometric types, `money`, `xml`, `tsvector` | `jsonb`, or a table of its own |
| `create type`: enums, composites, ranges | A domain, or a check |
| A trigger on `truncate` | A trigger on `delete` |
| Event triggers, rules, policies, extensions, partitions, materialized views, `truncate`, temporary tables | |

These work as on Postgres:

- Views, domains, and sequences
- SQL and PL/pgSQL functions and procedures
- Triggers on tables and views
- Identity columns and stored generated columns
- Unique, partial, and expression indexes, built `async`
