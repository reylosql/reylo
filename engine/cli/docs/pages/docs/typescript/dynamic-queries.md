# Dynamic queries (preview)

> Add type-checked filters, sorting, pagination, and row counts to imported SQL queries at runtime.

Filter, sort, and page a list query at run time with `.extend()`. Count its rows with `count()`. Values are bound as parameters, and the database uses your indexes:

`main.ts`:

```ts
import { limit, offset, orderBy, where } from "reylo";
import userPosts from "./user_posts.sql";

let posts = userPosts;
if (search !== undefined) {
  posts = posts.extend(where`${userPosts.$title} ilike ${`%${search}%`}`);
}

const page = posts.extend(
  where`${userPosts.$published_at} is not null`,
  orderBy`${userPosts.$published_at} desc nulls last`,
  limit(20),
  offset(40),
);
const rows = await sql.run(page, { user_id: 3 });
```

`user_posts.sql`:

```sql
select id, title, published_at
from posts
where user_id = :user_id
```

Calling `.extend()` returns a new query. The original is unchanged. The new query has the same `$`-prefixed columns, so `posts.$title` works too.

**Generated SQL**

Reylo wraps your statement unchanged inside an outer query:

```sql
select * from (
select id, title, published_at
from posts
where user_id = $1
) reylo_query where (reylo_query."title" ilike $2) and (reylo_query."published_at" is not null) order by reylo_query."published_at" desc nulls last limit $3 offset $4
```

How the database runs it:

- **Plain statements.** Your database merges the wrapper into your statement, so the planner uses your indexes.
- **Grouped statements.** With grouping, aggregates, `DISTINCT`, or window functions, your filters may run last.
- **Turso's own engine.** It doesn't merge the wrapper yet ([tursodatabase/turso#1534](https://github.com/tursodatabase/turso/issues/1534)). An `.extend()` query reads every row there.
- **Row counts.** With `count()`, Reylo selects `count(*)` over the same wrapper.

Without a bundler, import the helpers from `"reylo/clauses"`. This avoids loading the rest of `reylo`:

```ts
import { where, orderBy, limit, offset, sql, count } from "reylo/clauses";
```

## Filters

Write filters in your database's SQL with the `where` tag. Use the query's `$`-prefixed columns, which become quoted identifiers. Other values are bound as parameters:

```ts
import { where } from "reylo";
import userPosts from "./user_posts.sql";

let posts = userPosts.extend(where`${userPosts.$title} ilike ${"Release%"}`);
if (since !== undefined) {
  posts = posts.extend(where`${userPosts.$published_at} >= ${since}`);
}

const rows = await sql.run(posts, { user_id: 3 });
```

Multiple `where` filters are joined with `and`. Each is wrapped in parentheses, so an `or` inside one is safe. Interpolated values must be bindable data:

| Allowed | Refused |
| --- | --- |
| Strings, numbers, bigints, booleans, `null`, and bytes (`Uint8Array`, `Buffer`) | `undefined`, arrays outside Postgres, nested clauses, and queries |
| Values of a [`js.codecs`](https://reylo.dev/docs/configuration#jscodecs) type (such as `Temporal.Instant`, `Decimal`, `Float32Array`, or `Address4`) on Postgres and MySQL, when the query uses a codec | Codec values on SQLite, on queries with no codec column or parameter, or types the dialect lacks (`Temporal.Instant`, `Temporal.PlainTime`, and IP addresses on MySQL) |
| Arrays of those values on Postgres (for `= any(${ids}::int[])` or `= any(${days}::date[])`) | Other objects, including plain objects, `Date`, and other class instances (bind `JSON.stringify(value)`, `date.toISOString()`, or `decimal.toString()` and cast where needed) |

Match the format your column stores dates in. SQLite's `datetime()` writes `YYYY-MM-DD HH:MM:SS`, without the ISO `T`.

On SQL Server and ClickHouse, write each value's type after it, as in a `.sql` file:

**SQL Server**:

```ts
where`${userPosts.$title} like ${`%${search}%`}::nvarchar(200)`
```

**ClickHouse**:

```ts
where`${userPosts.$title} ilike ${`%${search}%`}::String`
```

The value can then be anything a parameter of that type takes, such as an array for ClickHouse's `Array(UInt64)`. Without a type, `.extend()` throws.

Use the `sql` tag for reusable or dynamic fragments. Nesting a `sql` fragment inside `where` or `orderBy` inlines its SQL:

```ts
import { where } from "reylo";
import { sql } from "reylo/postgres";
import userPosts from "./user_posts.sql";

const published = sql`${userPosts.$published_at} is not null`;

const posts = userPosts.extend(
  where`${published} and ${userPosts.$title} ilike ${"%postgres%"}`,
);
const rows = await sql.run(posts, { user_id: 3 });
```

On SQLite, write a fragment with `sql.fragment`, because `sql` runs at once. With an [adapter](https://reylo.dev/docs/typescript/adapters), import `sql` from `reylo`.

## Sorting

Write sorts in your database's `ORDER BY` syntax with the `orderBy` tag. Multiple sorts apply in order:

```ts
import { orderBy } from "reylo";
import userPosts from "./user_posts.sql";

const posts = userPosts.extend(
  orderBy`${userPosts.$published_at} desc nulls last`,
  orderBy`${userPosts.$id} asc`,
);
const rows = await sql.run(posts, { user_id: 3 });
```

For user-chosen sorts, pick from a fixed map of `sql` fragments. Don't interpolate raw strings. Columns only come from the query itself, so a request can't pick an arbitrary one:

```ts
import { orderBy } from "reylo";
import { sql } from "reylo/postgres";
import userPosts from "./user_posts.sql";

const sorts = {
  newest: sql`${userPosts.$published_at} desc nulls last`,
  title: sql`${userPosts.$title} asc`,
};

const posts = userPosts.extend(orderBy`${sorts[input.sort ?? "newest"]}`);
const rows = await sql.run(posts, { user_id: 3 });
```

A bound value can't be the whole sort key. Passing `` orderBy`${input.sort} desc` `` throws, because every row would sort the same. Values inside an expression are fine, as in `` orderBy`abs(${userPosts.$id} - ${target})` ``.

## Pagination

Page results with `limit()` and `offset()`:

```ts
import { limit, offset, orderBy } from "reylo";
import userPosts from "./user_posts.sql";

const page = userPosts.extend(
  orderBy`${userPosts.$id} desc`,
  limit(20),
  offset(((input.page ?? 1) - 1) * 20),
);
const rows = await sql.run(page, { user_id: 3 });
```

Both take whole numbers, 0 or more. Pass each at most once, after filters and sorts. Without a `limit()`, an `offset()` returns every remaining row.

For cursor pagination, filter past the last key you returned and sort on that column. With an index on it, no page scans and discards earlier rows:

```ts
import { limit, orderBy, where } from "reylo";
import userPosts from "./user_posts.sql";

const next = userPosts.extend(
  where`${userPosts.$id} < ${lastId}`,
  orderBy`${userPosts.$id} desc`,
  limit(20),
);
const rows = await sql.run(next, { user_id: 3 });
```

## Row counts

To count the rows your filters keep, wrap the query in `count()`. Running it returns a `number`:

```ts
import { count, where } from "reylo";
import userPosts from "./user_posts.sql";

let posts = userPosts;
if (search !== undefined) {
  posts = posts.extend(where`${userPosts.$title} ilike ${`%${search}%`}`);
}

const total = await sql.run(count(posts), { user_id: 3 });
//    ^? const total: number
```

Sorts are dropped, since order never changes a count. Counting a query with `limit()` or `offset()` throws. A count query has no `$` columns, and can't be extended further.

## Query rules

Rules for queries that use `.extend()` or `count()`:

- **List queries only.** The statement must return a list of rows (`many`). Single-row queries, write statements, and row-locking clauses like `for update` are refused.
- **No outer `order by` or `limit`.** Leave sorting and pagination out of the `.sql` file. Inner `order by` or `limit` clauses inside a CTE are allowed.
- **Unique named columns.** Every selected column must have a unique name, checked case-insensitively on MySQL, SQL Server, and SQLite. Unnamed single-column expressions need an `as` alias.
- **Matching query columns.** Filters and sorts can only use that query's columns. Passing another query's column that this one lacks is a type error.
- **Clause order.** Pass filters and sorts first, in any order, then `limit()` or `offset()`. Call `count()` without either, after any `.extend()` calls.
- **Values outside quotes.** Interpolating inside a string, quoted name, or comment throws. Write `` like ${`%${q}%`} ``, never `like '%${q}%'`. Fragments with an unclosed string, quoted name, or comment throw too.
- **SQLite and volatile columns.** SQLite recomputes a column that calls `random()` when you filter or sort on it. With `random() as r`, filtering on `r > 0` can still return rows below 0.
