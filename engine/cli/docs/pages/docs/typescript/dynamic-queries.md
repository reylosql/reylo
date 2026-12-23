# Dynamic queries (preview)

> Add type-checked filters, sorting, pagination, and row counts to imported SQL queries at runtime.

Filter, sort, and page a list query dynamically with `.extend()`, or count its rows with `count()`. Values bind as parameters, and the database uses your indexes:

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
const rows = await db.run(page, { user_id: 3 });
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

## Filters

Write filters in your database's SQL with the `where` tag, using `$`-prefixed columns on the query. Each `$` column becomes a quoted identifier, and other values bind as parameters:

```ts
import { where } from "reylo";
import userPosts from "./user_posts.sql";

let posts = userPosts.extend(where`${userPosts.$title} ilike ${"Release%"}`);
if (since !== undefined) {
  posts = posts.extend(where`${userPosts.$published_at} >= ${since}`);
}

const rows = await db.run(posts, { user_id: 3 });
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

const posts = userPosts.extend(
  where`${published} and ${userPosts.$title} ilike ${"%postgres%"}`,
);
const rows = await db.run(posts, { user_id: 3 });
```

## Sorting

Write sorts in your database's `ORDER BY` syntax with the `orderBy` tag. Multiple `orderBy` sorts apply in the order given:

```ts
import { orderBy } from "reylo";
import userPosts from "./user_posts.sql";

const posts = userPosts.extend(
  orderBy`${userPosts.$published_at} desc nulls last`,
  orderBy`${userPosts.$id} asc`,
);
const rows = await db.run(posts, { user_id: 3 });
```

For user-chosen sorts, pick from a fixed map of `sql` fragments instead of interpolating raw strings. Columns come only from the query itself, so a request cannot pick an arbitrary column:

```ts
import { orderBy, sql } from "reylo";
import userPosts from "./user_posts.sql";

const sorts = {
  newest: sql`${userPosts.$published_at} desc nulls last`,
  title: sql`${userPosts.$title} asc`,
};

const posts = userPosts.extend(orderBy`${sorts[input.sort ?? "newest"]}`);
const rows = await db.run(posts, { user_id: 3 });
```

Passing a bound value as a whole sort key, like `` orderBy`${input.sort} desc` ``, throws because every row would sort identically. Values inside a sort expression, like `` orderBy`abs(${userPosts.$id} - ${target})` ``, are allowed.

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
const rows = await db.run(page, { user_id: 3 });
```

Both `limit()` and `offset()` take whole numbers of 0 or more. Pass each at most once, after filters and sorts. Calling `offset()` without `limit()` returns every remaining row.

For cursor pagination, filter past the last returned key and sort on that column. An index on it serves each page without scanning and discarding earlier rows:

```ts
import { limit, orderBy, where } from "reylo";
import userPosts from "./user_posts.sql";

const next = userPosts.extend(
  where`${userPosts.$id} < ${lastId}`,
  orderBy`${userPosts.$id} desc`,
  limit(20),
);
const rows = await db.run(next, { user_id: 3 });
```

## Row counts

Wrap a query in `count()` to count the rows your filters keep. Running it gives a `number`:

```ts
import { count, where } from "reylo";
import userPosts from "./user_posts.sql";

let posts = userPosts;
if (search !== undefined) {
  posts = posts.extend(where`${userPosts.$title} ilike ${`%${search}%`}`);
}

const total = await db.run(count(posts), { user_id: 3 });
//    ^? const total: number
```

Any `orderBy` sort is dropped when counting, since order never changes a count. Counting a query with `limit()` or `offset()` throws. A count query has no `$` columns and cannot be extended further.

## Query rules

A query using `.extend()` clauses or `count()` must follow these rules:

- **List queries only.** The statement must return a list of rows (`many`). Single-row queries, write statements, and row-locking clauses like `for update` are refused.
- **No outer `order by` or `limit`.** Leave sorting and pagination out of the `.sql` file. Inner `order by` or `limit` clauses inside a CTE are allowed.
- **Unique named columns.** Every selected column must have a unique name, checked case-insensitively on MySQL and SQLite. Unnamed single-column expressions need an `as` alias.
- **Matching query columns.** Columns in a filter or sort must belong to that query. Passing another query's column that this one lacks is a type error.
- **Clause order.** Pass filters and sorts in any order before `limit()` or `offset()`. Call `count(query)` without `limit()` or `offset()`; a count query takes no further `.extend()` calls.
- **Values outside quotes.** Interpolating inside a string, quoted name, or comment throws. Write `` like ${`%${q}%`} ``, never `like '%${q}%'`. Fragments with an unclosed string, quoted name, or comment throw too.
- **SQLite and volatile columns.** SQLite merges the wrapper into the statement, so a column calling `random()` recomputes when filtered or sorted. Filtering `r > 0` on `random() as r` can still return rows below 0.
- **Postgres, MySQL, and SQLite.** ClickHouse and SQL Server are not supported.
