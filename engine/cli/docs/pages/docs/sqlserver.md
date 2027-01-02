# SQL Server (preview)

> How Reylo types SQL queries on SQL Server. Each column's type in TypeScript, null values, row counts, parameters, the mssql driver, migrations, and limits.

[Reylo](https://reylo.dev/) is an engine that infers the types of SQL queries from your live database, for TypeScript.

| | |
| --- | --- |
| SQL Server versions | 2019 or later, and Azure SQL; tested on 2022 |
| Connection | A `sqlserver://` or `mssql://` URL, or an ADO.NET connection string (`Server=…;Database=…`), in `DATABASE_URL` or [`direct_url`](https://reylo.dev/docs/configuration#direct_url) |
| Driver | `mssql` ([Driver](https://reylo.dev/docs/sqlserver#driver)) |
| Type checking | Reylo's engine connects to SQL Server itself. Your project needs no driver for it |

The examples on this page use this schema:

**View the schema behind the examples**

```sql
create table users (
  id int identity(1, 1) primary key,
  name nvarchar(100) not null,
  email nvarchar(255) unique,
  active bit not null default 1,
  created_at datetime2(3) not null default sysutcdatetime()
);
```

```sql
create table orders (
  id bigint identity(1, 1) primary key,
  user_id int not null references users (id),
  total decimal(12, 2) not null,
  placed_at datetimeoffset(3) not null default sysdatetimeoffset(),
  ships_on date,
  receipt varbinary(max)
);
```

## Connection

Name the database with a `sqlserver://` URL or an ADO.NET connection string:

**URL**, `.env`:

```sh
# or mssql://
DATABASE_URL="sqlserver://reylo:secret@localhost:1433/app?trustServerCertificate=true"
```

**Connection string**, `.env`:

```sh
DATABASE_URL="Server=localhost;Database=app;User ID=sa;Password=secret;TrustServerCertificate=true"
```

Connections are encrypted by default:

- **`encrypt=false`** encrypts the login alone. The certificate is checked only where the server forces encryption. A Microsoft Entra ID sign-in still encrypts the whole session and checks the certificate.
- **`encrypt=strict`** uses TDS 8.0 strict encryption, and ignores `TrustServerCertificate`.
- **`trustServerCertificate=true`** accepts a certificate your machine doesn't trust, such as one in Docker.

In a URL, put the database in the path, or override it with `database=`.

### Named instances

Named instances look up their port through SQL Server Browser on UDP 1434:

**Connection string**, `.env`:

```sh
DATABASE_URL="Server=localhost\SQLEXPRESS;Database=app;User ID=sa;Password=secret;TrustServerCertificate=true"
```

**URL**, `.env`:

```sh
# or ?instanceName=SQLEXPRESS
DATABASE_URL="sqlserver://sa:secret@localhost/SQLEXPRESS/app?trustServerCertificate=true"
```

To skip the lookup, pass the port directly as `host\instance,port`.

### Windows sign-in, named pipes, and LocalDB

On Windows, integrated authentication (SSPI), named pipes, and LocalDB work too:

**Windows sign-in**, `.env`:

```sh
# or Trusted_Connection=yes, SSPI, or ?integratedSecurity=true in a URL
DATABASE_URL="Server=localhost;Database=app;Integrated Security=true;TrustServerCertificate=true"
```

**Named pipe**, `.env`:

```sh
# or Server=np:. or \\host\pipe\sql\query
DATABASE_URL="Server=np:localhost\SQLEXPRESS;Database=app;Integrated Security=true;TrustServerCertificate=true"
```

**LocalDB**, `.env`:

```sh
# starts the instance if stopped; name the database with Database=
DATABASE_URL="Server=(localdb)\MSSQLLocalDB;Database=app;Trusted_Connection=True"
```

Windows sign-in uses Kerberos if the domain offers it, and NTLM otherwise. It only works on Windows. On Linux and macOS, use a SQL login or [Microsoft Entra ID](https://reylo.dev/docs/sqlserver#entra-id). With `Encrypt=true`, LocalDB still connects without encryption, as in `SqlClient`.

### Connection-string keywords

Keywords follow `Microsoft.Data.SqlClient`. Case doesn't matter, and the last of a repeated keyword wins. Quote values with single or double quotes, and double any inner quote. In `direct_url`, a `$(…)` command's output is quoted for you if it holds a semicolon or quote.

Supported keywords:

| Keyword | Synonyms | Effect |
| --- | --- | --- |
| `Server` | `Data Source`, `Address` | Host, `host\instance`, `host,port`, named pipe, or `(localdb)\…` |
| `Database` | `Initial Catalog` | Target database name |
| `User ID` | `UID` | SQL login or Entra ID client ID |
| `Password` | `PWD` | SQL login password or Entra ID client secret |
| `Integrated Security` | `Trusted_Connection` | `true`, `yes`, or `SSPI` for Windows integrated sign-in |
| `Server SPN` | `ServerSPN` | Kerberos service principal name for Windows sign-in (URL `serverSpn=`), replacing `MSSQLSvc/<host>:<port>` |
| `Encrypt` | — | `true` (default), `false` (login only, but all of an Entra ID sign-in), or `strict` (TDS 8.0) |
| `TrustServerCertificate` | — | Skip certificate verification (ignored when `Encrypt=strict`) |
| `Authentication` | — | Same values as URL [`authentication=`](https://reylo.dev/docs/sqlserver#entra-id) |
| `Connect Timeout` | — | Connection timeout in seconds |
| `Application Name` | — | Application name reported to SQL Server |
| `ApplicationIntent` | — | Set `ReadOnly` for read-only routing |
| `MultiSubnetFailover` | — | Parallel multi-subnet connection |
| `IP Address Preference` | — | IPv4/IPv6 connection preference |
| `Host Name In Certificate` | — | Expected hostname when verifying TLS certificates |
| `Packet Size` | — | TDS packet size |
| `Workstation ID` | — | Workstation name reported to SQL Server |
| `Pooling`, `Max Pool Size`, `MultipleActiveResultSets`, `Command Timeout` | — | Accepted and ignored |

Reylo refuses keywords it can't honor, by name. No error prints the password:

| Refused keyword | Reason |
| --- | --- |
| `AttachDbFilename` | Name the database with `Database=` instead |
| `Failover Partner`, `Server Certificate` | Unsupported connection target or TLS override |
| `Column Encryption Setting=Enabled`, `User Instance=true` | Unsupported SQL Server features |
| Non-TCP `Network Library`, ODBC `Driver` | Unsupported transport or driver keyword |
| Non-SQL-Server keys (such as `Host=`) | Other databases take their own URL format |

## Microsoft Entra ID

To sign in to Azure SQL with Microsoft Entra ID, say how in `authentication`:

`.env`:

```sh
DATABASE_URL="sqlserver://myserver.database.windows.net/app?authentication=ActiveDirectoryDefault"
```

Where each value gets its token:

| `authentication=` | Where the token comes from |
| --- | --- |
| `ActiveDirectoryDefault` | Each of the others in turn: a service principal from the environment, a workload identity, the Azure CLI, the Azure Developer CLI, then the host's managed identity |
| `ActiveDirectoryAzureCli` | The Azure CLI, after `az login` |
| `ActiveDirectoryManagedIdentity` | The Azure host's managed identity. For a user-assigned one, put its client ID as the URL's user |
| `ActiveDirectoryWorkloadIdentity` | The token file Kubernetes mounts, with `AZURE_CLIENT_ID` and `AZURE_TENANT_ID` |
| `ActiveDirectoryServicePrincipal` | An application's client secret. Put its client ID as the URL's user and the secret as its password. The tenant goes in `tenantId` or `AZURE_TENANT_ID` |

A service principal from the environment uses `AZURE_TENANT_ID`, `AZURE_CLIENT_ID`, and `AZURE_CLIENT_SECRET`. This sign-in is only for Reylo's own connection, for type checks and migrations. Your `mssql` pool signs in as you configure it.

## Where types come from

Reylo types each query from SQL Server's own description of it.

Reylo asks the live database to describe the query. Parameters come from [`sp_describe_undeclared_parameters`](https://learn.microsoft.com/en-us/sql/relational-databases/system-stored-procedures/sp-describe-undeclared-parameters-transact-sql), and columns from [`sys.dm_exec_describe_first_result_set`](https://learn.microsoft.com/en-us/sql/relational-databases/system-dynamic-management-views/sys-dm-exec-describe-first-result-set-transact-sql). Reylo adds which columns are never null, and how many rows the query returns.

## Data types

Each SQL Server type has one TypeScript type:

| SQL type | TypeScript | The value `.run()` returns |
| --- | --- | --- |
| `tinyint`, `smallint`, `int`, `count(*)` | `number` | `2026` |
| `bigint`, `count_big(*)` | `bigint` | `9007199254740993n` |
| `bit` | `boolean` | `true` |
| `decimal`, `numeric`, `money`, `smallmoney` | `string` | `"12.50"` |
| `float`, `real` | `number` | `1.5` |
| `char`, `varchar`, `nchar`, `nvarchar`, `text`, `ntext`, `xml` | `string` | `"Ada"` |
| `binary`, `varbinary`, `image`, `rowversion` | `Uint8Array` | `Uint8Array.of(0, 255)` |
| `uniqueidentifier` | `string` | `"6F9619FF-8B86-D011-B42D-00C04FC964FF"` |
| `date` | `string` | `"2026-10-20"` |
| `time` | `string` | `"10:00:00.123"` |
| `datetime2`, `datetime`, `smalldatetime` | `string` | `"2026-10-20T10:00:00.123"` |
| `datetimeoffset` | `string` | `"2026-10-20T10:00:00.123+05:30"` |
| `for json` subquery | inferred object or array | `[{ id: 1, total: 12.5 }]` |

How some columns are typed and read:

- **String checks.** A column limited by `check (status in ('open', 'paid'))` is still a `string`. SQL Server ignores trailing spaces when it compares strings, so `'open '` passes that check.

- **Integer checks.** With `check (rating in (1, 2, 3))`, a column is a union of those numbers in a query with a `where`. A parameter written to it is still a `number`. So is a value inside JSON.

- **IDs.** A `uniqueidentifier` comes back in capitals, as SQL Server writes it.
- **UTF-8 collations.** A `char`, `varchar`, or `text` column in a `_UTF8` collation can hold ill-formed bytes. SQL Server refuses `0xFF`, but stores `0xEDA080`, `0x618062`, and `0xF4908080`. They come back from `.run()` as `U+FFFD`. To read the raw bytes, use `cast(v as varbinary(100))`.

### IDs

In TypeScript, an unambiguous foreign key takes the ID type of its primary key:

`main.ts`:

```ts
import orders from "./ss_user_orders.sql";

const rows = await db.run(orders, { user: 42 });
//    ^? const rows: {
//           id: Id<bigint, "dbo.orders.id">;
//           user_id: Id<number, "dbo.users.id">;
//       }[]
```

`ss_user_orders.sql`:

```sql
select id, user_id from orders where user_id = @user
```

This works for single-column primary keys that are integers, characters, or `uniqueidentifier`. Each key is named `schema.table.column`. A parameter takes the key's ID type when you write it to the column, or compare the two with `=`, `<>`, `in`, or `not in`. The foreign key must be enabled and trusted.

What keeps plain types:

- **Whole statements.** A `merge`, a statement with a `with` or a `union`, or one whose `from` reads anything but the database's own tables and views. The same goes for a batch of several statements.
- **Parameters.** One in a subquery, in an `insert … select`, or in an `insert` that doesn't list its columns.
- **Keys and expressions.** Composite and alternate unique keys, casts, expressions, and views.

Pass a plain value or an ID of the right type. An ID widened to a plain primitive loses the distinction. To turn the check off, set [`js.brand_ids`](https://reylo.dev/docs/configuration#jsbrand_ids) to `false`.

### Decimals

Decimals and money come back as their exact text, with their scale:

`main.ts`:

```ts
import totals from "./ss_totals.sql";

const sums = await db.run(totals);
//    ^? const sums: {
//           user_id: Id<number, "dbo.users.id">;
//           spent: string;
//           orders: bigint;
//       }[]
```

`ss_totals.sql`:

```sql
select user_id, sum(total) as spent, count_big(*) as orders
from orders
group by user_id
```

Reading decimals and money at run time waits on tedious's `decimalAsString` option ([tediousjs/tedious#1839](https://github.com/tediousjs/tedious/pull/1839)). Until tedious releases it, `.run()` throws on decimal and money columns. It also throws on a decimal parameter that a JavaScript number would round, unless its column has fewer places.

### Dates and times

A date or time comes back as ISO 8601 text, with as many digits as its type keeps. A `time(7)` gives `"10:00:00.1234567"`. A `datetimeoffset` keeps the offset it was written with:

`main.ts`:

```ts
import recentOrders from "./ss_recent_orders.sql";

const recent = await db.run(recentOrders, { since: "2026-10-01T00:00:00Z" });
//    ^? const recent: {
//           id: Id<bigint, "dbo.orders.id">;
//           placed_at: string;
//           ships_on: string | null;
//       }[]
```

`ss_recent_orders.sql`:

```sql
select id, placed_at, ships_on
from orders
where placed_at >= @since
```

Pass a date or time in the same format. Comparisons keep up to seven fractional digits. A parameter that shares its type with a `datetime` column, as in `coalesce(@at, placed)`, keeps only the digits that type has. SQL Server rounds a write to its column's precision. A `datetimeoffset` parameter takes its offset or `Z`, and works today. Reading `datetimeoffset` columns waits on tedious exposing the offset ([tediousjs/tedious#1840](https://github.com/tediousjs/tedious/pull/1840)). Until it ships, `.run()` throws on them.

## Nullability

Each column can be null unless Reylo can tell it never is ([Inference](https://reylo.dev/docs?example=left-joins#inference)). On SQL Server:

- **The server's description.** Reylo starts from whether SQL Server describes each column as nullable. SQL Server marks most computed expressions nullable, such as `upper(name)`.
- **Expressions over columns that are never null** are never null, such as `upper(u.name)` or `total * 2`. This needs `ANSI_WARNINGS` on, as `mssql` sets it. An overflow then fails instead of giving `NULL`.
- **A `where` test** makes its column non-null, even across a `left join`. For example, `where o.total > @min` rules out a missing order.
- **What a write returns.** A column that a write sets to a non-null value isn't null in `output`. The same goes for a column its `where` tests and the write leaves alone, as in `delete from posts output deleted.slug where slug = @slug`.
- **Check constraints.** A column is non-null wherever a check would fail if it were null. With `check (kind <> 'service' or name is not null)`, `name` is non-null under `where kind = 'service'`. The same goes for `check (kind = 'circle' and radius is not null or kind = 'square' and side is not null)`. Write the kind as a literal, since Reylo doesn't know a parameter's value. This covers a `select` from one table with a `where`. It also covers inner and left joins where some column equals a value, as in `kind = 'service'`, but not a join with `top 1`. A check added or enabled `with nocheck` doesn't count.
- **Case branches.** Each branch of a `case` or `iif` is narrowed by its own `when`, and by every earlier `when` having failed. After `when note is null`, `note` is non-null in the `else`. A `case` with no `else` stays nullable.
- **Counts and rankings** are never null: `count(*)`, `count_big(*)`, `row_number()`, and `rank()`.
- **Aggregates over non-empty groups.** With a non-null argument, `sum`, `avg`, `min`, `max`, and `string_agg` are non-null when every group holds a row. That includes `string_agg` with `within group (order by …)`. Every group holds a row under a plain `group by`, a positive-count `having`, or a `select` with no `from` and no `where`. With `rollup`, `cube`, `grouping sets`, or `group by all`, they stay nullable. For example, `select max(total) as largest from orders having count(*) > 0` infers a non-null `largest`. Calling `.run()` still returns a row or `null`.
- **Window functions.** Over a window, `sum`, `avg`, `min`, `max`, `first_value`, and `last_value` are non-null when their argument is non-null. The window must have no frame clause, or a frame that spans the current row, such as `rows between 1 preceding and 1 following`. With a named window like `over w`, or a frame that can be empty, such as `rows between 1 following and 2 following`, they stay nullable.

Compare non-null expressions with columns from a `left join`:

`main.ts`:

```ts
import usersWithOrders from "./ss_users_with_orders.sql";

const rows = await db.run(usersWithOrders);
//    ^? const rows: {
//           name: string;
//           shout: string;
//           total: string | null;
//           ships_on: string | null;
//       }[]
```

`ss_users_with_orders.sql`:

```sql
select u.name, upper(u.name) as shout, o.total, o.ships_on
from users u
left join orders o on o.user_id = u.id
```

## Cardinality

Reylo infers how many rows a query returns from its keys, aggregates, and `top`:

- **A key.** With `where id = @id` on a primary key or a unique key, a query returns at most one row. It doesn't count if SQL Server converts the key to a type where two keys can be equal. Compared with a number, the `varchar` keys `'01'` and `'1'` both equal `1`. Compared with a `real`, the `int` keys `16777216` and `16777217` are equal too.
- **A key compared with a converted value** finds one row, as in `where id = convert(uniqueidentifier, @id)` or `where token = hashbytes('SHA2_256', @token)`.
- **A filtered unique index** counts when the query includes the index's filter, such as `deleted_at is null`. The filter can test for null, or use `=`, `<>`, or `in` with strings and whole numbers. If it's just `code is not null`, `where code = @code` is enough.
- **A join on keys** returns at most one row. For example, `where o.id = @id` finds the order, and `on u.id = o.user_id` its user. Inner and left joins count. The compared columns must both be integers, or share a type and a collation. A `char` matches a `varchar`, an `nchar` an `nvarchar`, and a `binary` a `varbinary`.
- **A read of the past** with `for system_time as of` returns any number of rows, even by a key. Two transactions that overlap can leave two rows with the same key at one instant. Add `top 1` to get a row or `null`.
- **A `top 1`**, `top (1)`, or `fetch next 1 rows only` returns at most one row.
- **An aggregate** with no `group by` returns exactly one row. With a `having` or `offset` clause, or a `top` that can be 0, it's at most one.
- **An aggregate in a subquery** that reads only outer columns aggregates the outer query, such as `count(c.id)` in `(select count(c.id) from orders)`. The subquery returns one row for each row it reads, unless `top 1` or `fetch next 1 rows only` limits it. As a scalar column, it can be `null`. Without that limit, `without_array_wrapper` types it as a string instead of one object.
- **A rollup or cube.** With `group by rollup (…)` or `cube (…)`, even a key lookup returns any number of rows, because SQL Server adds total rows. The same goes for `grouping sets`, `with rollup`, and `group by all`. A plain `group by` on a key lookup still returns at most one row. So does `rollup (…)` or `cube (…)` with `top 1` or `fetch next 1 rows only`.
- **A write with `output`** returns what it outputs. An `insert … values` of one row returns one row, or at most one if a unique index ignores duplicates. An `update` or `delete` of one table that matches a unique key returns at most one row. Any other `update`, `delete`, or `merge` returns any number. With no `output`, a write returns nothing, or the rows a trigger on its table returns.

Inserting one row with `output` returns that single row:

`main.ts`:

```ts
import addUser from "./ss_add_user.sql";

const user = await db.run(addUser, { name: "Ada", email: "ada@example.com" });
//    ^? const user: {
//           id: Id<number, "dbo.users.id">;
//           created_at: string;
//       }
```

`ss_add_user.sql`:

```sql
insert into users (name, email)
output inserted.id, inserted.created_at
values (@name, @email)
```

## Parameters

### Placeholders

Write parameters as `@name`, as in T-SQL, and pass `.run()` an object with those names:

`ss_by_email.sql`:

```sql
select id, name from users where email = @email
```

Reylo's `:name` works too. Use one of the two per statement. A name with two `@`s, such as `@@rowcount`, is SQL Server's own function.

### What a parameter takes

A parameter accepts the same values `.run()` returns for its type. It's bound as the type SQL Server deduced. So a `varchar` column is compared with a `varchar`, and can use its index:

| SQL type | A parameter takes |
| --- | --- |
| `tinyint`, `smallint`, `int` | `number` |
| `bigint` | `number`, `bigint`, or a string of digits |
| `bit` | `boolean` |
| `decimal`, `numeric`, `money`, `smallmoney` | `string` |
| `float`, `real` | `number` |
| `char`, `varchar`, `nchar`, `nvarchar` | `string` |
| `binary`, `varbinary` | `Uint8Array` |
| `uniqueidentifier`, `date`, `time`, `datetime2`, `datetimeoffset` | `string` |

A `varchar` parameter takes the characters in the database's code page. With any other, such as `李` in a Latin1 database, `.run()` throws. Keep such text in an `nvarchar` column. For a `_UTF8` column, cast the parameter, as in `cast(@name as nvarchar(max))`. Cast it too for a column with a collation of its own. SQL Server turns a character that column can't hold into another, such as `€` into `?`, and `=` then finds the wrong row.

A decimal is compared as it is, so `9.994` doesn't match the `9.99` in a `decimal(12, 2)` column. When you write it, the column rounds it. A JavaScript number can't carry every digit of some values, such as `1.4000000000000001`. Until tedious releases `decimalAsString`, `=` still rounds such a value first, and a range throws.

A decimal parameter that you multiply or divide by, as in `total * @rate`, is bound with its own digits. The result keeps them all, so its scale follows the value. For a fixed scale, cast it: `cast(total * @rate as decimal(12, 2))`. A `money` column times a parameter is a decimal too: `cast(cash * @rate as money)` makes it a `money` again.

Some SQL needs those digits written down. In `isnull(case when vip = 1 then @rate end, rate) * total`, the `rate` column takes the parameter's type. In `concat('$', total * @rate)`, the text takes its length. Reylo refuses both until you cast the parameter, as in `@rate::decimal(9, 4)`. A whole number needs its cast there too, as in `isnull(case when vip = 1 then @count::int end, qty) * 2`, since SQL Server can take any parameter beside an `int` for one.

A `sum` already has 38 digits, the most SQL Server keeps. So `sum(total) * @rate` is cut to 6 decimals. Multiply each row instead: `sum(total * @rate)`.

Cast the parameter where `round` is around the sum: `round(sum(total * @rate::decimal(9, 4)), 2)`. SQL Server calls it a `float` there, which can round a cent wrong. The same goes for a product a `with` names and the query rounds, and for `round(fee * @rate, 2)` where `fee` is a `smallmoney`.

### Casts

Cast a parameter whose type SQL Server can't deduce, as in a `select` list:

`ss_echo.sql`:

```sql
select @n::int + 1 as next, cast(@label as nvarchar(40)) as label
```

How Reylo's `::` casts map to SQL Server:

- **Common types.** Reylo writes `::int` as `cast(… as int)`. It maps `::text` to `nvarchar(max)`, `::boolean` to `bit`, and `::timestamptz` to `datetimeoffset(7)`.
- **Floats.** Casts to `::real` and `::float(1)`–`::float(24)` map to `real`. Casts to `::float` and `::float(25)`–`::float(53)` map to `float`. Precisions outside 1–53 are refused.

If wider text or binary input could change the result type, `.run()` rejects values that are too long.

- **Longer inputs.** Cast to a `max` type, as in `datalength(cast(@x as nvarchar(max)) + N'x')`. Use `nvarchar(max)` or `varchar(max)` for text, and `varbinary(max)` for bytes.
- **Direct comparisons.** A test such as `where title = @x` still accepts longer values.
- **`openjson(@doc)`.** Untyped, it needs a cast: `openjson(cast(@doc as nvarchar(max)))`.
- **`query["~standard"].query.encode()`.** It refuses any query whose result type wider input could change, even for short values, because it passes only raw values. Use `.run()`, or cast the parameter in SQL.

### Parameters that may be null

A parameter accepts `null` in two places. Such a parameter is optional in `.run()`, and leaving it out passes `null`.

**Cast to `nullable(…)`**

A cast to `nullable(type)` makes the parameter that type or `null`. To filter only when a value is given, read it into a variable:

SQL Server:

```sql
declare @e nvarchar(255) = @email::nullable(nvarchar(255));

select id, name from users where @e is null or email = @e
```

```ts
// Params
{ email?: string | null }
// Returns
{ id: number; name: string }[]
```

**Written to a nullable column**

A parameter written directly into a nullable column in an `insert`, `update`, or `merge` accepts `null` with no cast:

SQL Server:

```sql
insert into orders (user_id, total, ships_on)
values (@user_id, @total, @ships_on)
```

```ts
// Params
{
  user_id: Id<number, "dbo.users.id">;
  total: string;
  ships_on?: string | null;
}
// Returns
void
```

Any other cast sets the parameter's whole type, so `@email::nvarchar(255)` never accepts `null`. Null tests, `isnull`, and `coalesce` don't make a parameter nullable.

## Batches

A file can hold a whole T-SQL batch:

`main.ts`:

```ts
import recentByDays from "./ss_recent_by_days.sql";

const recent = await db.run(recentByDays, { days: 7 });
//    ^? const recent: {
//           id: bigint;
//           total: string;
//           placed_at: string;
//       }[]
```

`ss_recent_by_days.sql`:

```sql
declare @since datetime2(3) = dateadd(day, -@days, sysdatetime());

select id, total, placed_at
from orders
where placed_at > @since
```

How Reylo types a batch:

- **Parameters** are the `@name`s the batch doesn't declare, as in `sp_executesql`. Here `@days` is one, and `@since` is a variable. An argument's name in an `exec`, as in `exec dbo.find_user @id = @id`, belongs to the procedure.
- **The result** comes from the statement that returns rows: a `select`, or a write with `output`. SQL Server types it across every path through the batch. Reylo narrows its nullability and cardinality as for a single statement. A variable the batch declares counts as one value of its type, so `where id = @key` matches a key as a parameter does.
- **A result in a branch** of an `if`, in a `catch`, or after a `return`, may not come. One row becomes at most one. So does one in a `try`, unless its `catch` always raises: with `throw`, after a `;`, or with `raiserror` at severity 11 or higher. If each branch of an `if` returns rows, the types are SQL Server's alone.
- **An `exec`** is typed by its procedure's first result set, and returns an array.
- **A batch returns one result set.** A file whose batch may return two is an error. If a procedure returns a second, `.run()` throws.
- **Session options** such as `set ansi_warnings off` turn off Reylo's extra rules. Statements after one keep SQL Server's types alone.

## JSON

A subquery that ends in `for json path` is typed as the array it builds, and `.run()` returns it parsed:

`main.ts`:

```ts
import ordersByUser from "./ss_orders_by_user.sql";

const users = await db.run(ordersByUser);
//    ^? const users: {
//           id: Id<number, "dbo.users.id">;
//           name: string;
//           orders: {
//               id: bigint;
//               total: string;
//               ships_on?: string;
//           }[];
//       }[]
```

`ss_orders_by_user.sql`:

```sql
select u.id, u.name,
  isnull((
    select o.id, o.total, o.ships_on
    from orders o
    where o.user_id = u.id
    order by o.id
    for json path
  ), '[]') as orders
from users u
```

How Reylo infers nested JSON shapes:

- **A NULL value leaves its key out** of the object, so a nullable column's key is optional. With `include_null_values`, it's `null` instead. In SQL Server 2022's `json_object`, a NULL value is `null` too. There, `absent on null` leaves its key out.
- **Over no rows the subquery is NULL.** Wrap it in `isnull(…, '[]')` for an empty array.
- **A name with dots** nests its last part in objects named by the others, as in `o.total as [amount.value]`.
- **One object** instead of an array comes from `without_array_wrapper`, if the subquery returns at most one row, as with `top 1`. A `root('name')` wraps the whole in an object with that key.
- **Inside a document**, a nested `for json` subquery is written as the JSON it builds. So are `json_query(…)`, `json_modify(…)`, and `isnull(…, '[]')` of one, and SQL Server 2022's `json_object` and `json_array`. Any other text is a string. So is a `without_array_wrapper` subquery there, or `isnull` of one, unless `json_query(…)` wraps it.
- **A document from elsewhere.** An `nvarchar(max)` or `nvarchar(4000)` column of a view, a derived table, or a `with` query may hold a document, and so may a computed column. Inside another document it's typed as any JSON. For a string, cast it to a shorter type, as in `cast(name as nvarchar(200))`.
- **Values in a document** have the type their column does, with your [codecs](https://reylo.dev/docs/configuration#jscodecs) applied.
- **Text and numbers you write** are typed as themselves, so `'card' as kind` is `{ kind: "card" }`.
- **A `case` or `iif`** is text, even if every branch builds JSON. At the top it's a `string`, and inside a document it's written as one. With `json_query(…)` in a branch, it's typed as any JSON there.
- **JSON array aggregates** on SQL Server 2025 and Azure SQL return parsed arrays with typed items, including built objects. A `json_arrayagg(v order by id)` call skips SQL nulls unless `null on null`, and returns `[]` if all are skipped. Over no rows, it returns `null`. A plain `select json_arrayagg(v) as xs from t` without `group by`, `having`, or `top` returns one row. Decimals keep exact digits as strings, and a `bigint` stays exact.
- **Floats inside JSON** keep 16 significant digits for `float` and 8 for `real`. So `0.30000000000000004` comes back as `0.3`, and the largest `float` as `Infinity`. To write all 17 digits as text, use `convert(varchar(30), d, 3)`.
- **Spatial and hierarchy columns** are refused inside `json_object()` and `json_array()`, naming the column that holds the document. SQL Server 2025 rejects `hierarchyid`, `geometry`, and `geography` at run time. SQL Server 2022 writes empty XML strings. Convert them with `h.ToString()` or `g.STAsText()`.
- **SQL Server 2025's `json` type** (`json_object(… RETURNING json)` or a `json` column) writes numbers with exponents as scale-10 decimals. So `1e-7` becomes `0.0000001000`, and anything below `5e-11` becomes `0`. Unpaired surrogates are written as `U+FFFD`.
- **SQL Server 2025's `JSON_OBJECTAGG(tag : cost)`** returns a parsed map with typed values, not raw `nvarchar`. Over no rows, it returns `null`. With `ABSENT ON NULL`, SQL nulls are left out. Decimals keep exact digits as strings, and a `bigint` stays exact.
- **A `json_query` path** like `json_query(doc, '$.child')` picks a nested value that may be missing. It's typed as nullable JSON, since SQL Server has no JSON Schema check to type it by.
- **Joined tables under `for json auto`** nest by rules of their own, so the document is typed as any JSON. Over one table, it's typed as `path` is.

## Database errors

With [`.try()`](https://reylo.dev/docs/typescript/api#try), a SQL Server error comes back as `{ error }`:

| Field | What it holds |
| --- | --- |
| `number` | The error's number, such as `2627` |
| `state` | Its state. It tells apart the places one number is raised from |
| `class` | Its severity, from 11 to 25 |
| `message` | The server's message |
| `constraint` | On a duplicate key, a foreign key, or a check, the constraint or the unique index |
| `table` | The table the message names, such as `dbo.users` |
| `column` | The column a `NULL` is refused for, or a value is cut to fit |

## Driver

Reylo runs SQL Server queries on `mssql`. Pass a `ConnectionPool`, or a `Transaction` your app opened:

`main.ts`:

```ts
import sql from "mssql";
import { reylo } from "reylo/adapters/mssql";
import getUser from "./ss_get_user.sql";

const pool = await new sql.ConnectionPool({
  server: "localhost",
  database: "app",
  user: "reylo",
  password: process.env.DB_PASSWORD,
  options: { decimalAsString: true },
}).connect();

const db = reylo(pool);
const user = await db.run(getUser, { id: 1 });
```

`ss_get_user.sql`:

```sql
select id, name, email from users where id = @id
```

Set up the pool:

- **`options.decimalAsString`.** Set it, so the pool reads exact decimals once tedious ships it ([tediousjs/tedious#1839](https://github.com/tediousjs/tedious/pull/1839)).
- **`options.useUTC`.** Leave it on, its default. With `useUTC: false`, `.run()` throws.
- **Other options.** These don't affect Reylo's queries, since Reylo decodes results itself.

An [`AbortSignal`](https://reylo.dev/docs/typescript/api#cancellation) is only checked before a query is sent. A running query finishes normally.

Use `mssql` 11 or later. Versions 8–10 reject `bigint` parameters past 2^53. Versions 7 and older can store non-ASCII `varchar` characters as different ones, so Reylo refuses them there.

## Migrations

Both `reylo migrate` and `reylo db` support SQL Server ([Migrations](https://reylo.dev/docs/migrate)). Shadow databases need `CREATE ANY DATABASE`, which the `dbcreator` role grants. Migration files hold T-SQL batches separated by `GO` lines:

`migrations/20261020100000_orders_view.sql`:

```sql
alter table orders add status varchar(10) not null default 'open';
GO
create view open_orders as select id, user_id, total from orders where status = 'open';
```

How SQL Server migrations behave:

- **Views, procedures, and functions** each open a batch of their own. So do triggers and `create schema`. Generated plans insert the `GO` lines.
- **A repeat count** like `GO 3` runs the batch before it that many times, as in `sqlcmd`.
- **A statement after an `alter table … add`** that reads the new column goes in a later batch. SQL Server compiles a whole batch before running it.
- **A file runs in one transaction**, DDL included. If it fails, nothing is left behind.
- **Leave transaction control out of migration files.** A `commit` or `rollback` in a file, such as inside `begin try … begin catch`, ends Reylo's transaction. Reylo then stops without recording the file, and reports that it can't tell what took effect. If a file leaves a transaction open, or catches an error that prevents commit, it's rolled back and reported as failed.
- **Shadow databases** use the target database's collation and compatibility level. A function the target's level refuses, like `string_split` below level 130, fails in replay, not on deploy.
- **Unnamed constraints** like an unnamed primary key get different system names per database. Generated migrations look up the name before dropping it.
- **A system-versioned table** is made and dropped with its history table. A plan never touches the history table on its own.

## Limits

What Reylo can't type or run on SQL Server yet, and what to do instead:

| Limit | Instead |
| --- | --- |
| Reading `decimal`, `numeric`, `money`, `smallmoney`, or `datetimeoffset` columns at run time. Until both tedious changes ship, `.run()` throws on them | Waits on tedious ([tediousjs/tedious#1839](https://github.com/tediousjs/tedious/pull/1839), [tediousjs/tedious#1840](https://github.com/tediousjs/tedious/pull/1840)) |
| A connection your app sets to `read uncommitted`. It can read a row before SQL Server refuses it for breaking a `check`, so a column read as non-null through the check can be `NULL`. Reylo reads the setting, and `with (nolock)`, only where the query file has them | Keep the default isolation level, or declare the column `not null` |
| A connection your app sets to `ansi_nulls off`. There, `kind not in ('draft', 'sent')` also keeps the rows whose `kind` is `NULL`, so a column read as non-null through that `where` can be `NULL` | Leave `ansi_nulls` on, its default |
| A connection your app sets to `concat_null_yields_null off`. SQL Server computes a computed column again there. A unique key on one can then find two rows, and `.run()` throws | Leave `concat_null_yields_null` on, its default |
| A key lookup that returns two rows because another transaction changes them during the read. Then `.run()` throws. A read can see one row twice as it moves, most often `with (nolock)` or under `read uncommitted`. Through a filtered unique index on a small table, it can also see a soft-deleted row and its replacement | Leave out `nolock` and turn on `read_committed_snapshot`, the default on Azure SQL Database. Or add `top 1` to the query |
| An `isnull` whose first argument multiplies a small integer by a parameter, as in `isnull(tiny * @rate, price)`. It takes the product's type, so a large `price` is an overflow error | Use `coalesce(tiny * @rate, price)` |
| A batch that returns several result sets | A file for each result set |
| A temporary table. SQL Server describes one in no batch | A table variable: `declare @t table (id int)` |
| A cursor | A `select`. If the batch reads the rows in steps, select into a table variable |
| `rows(…)` and `row(…)` parameters | A parameter per value |
| An interactive, device-code, or password sign-in with Microsoft Entra ID | `az login`, then `authentication=ActiveDirectoryAzureCli` |
| Kerberos / Windows integrated sign-in on Linux and macOS | Use a SQL Server login or [Microsoft Entra ID](https://reylo.dev/docs/sqlserver#entra-id) |
| A statement that ends in `for json`. SQL Server sends it as text split over several rows | Select it as a subquery: `select (select … for json path) as rows` |
| `migrate.exclude` in `.reylo.yaml` and `migrate(pool)` in code | Not supported in preview yet. Run migrations with `reylo migrate` or `migrate({ url })` |
| Lock warnings for blocking rewrites (in `reylo migrate new` and `--dry-run`), and dry-run counts of rows that break a new check, foreign key, or unique constraint | Not reported in preview yet. Before deploying, check a large table's lock cost, such as an `alter column` to a narrower type. Check the rows with a `select` first, or the deploy fails and rolls the file back |
