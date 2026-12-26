// Prisma ORM 8: `prisma contract infer` writes the database's tables as models in `contract.prisma`, and `prisma contract emit` the types each query is built on, through its ORM client (`db.orm`) or its SQL query builder (`db.sql`), whichever types the query better. What neither can say is its raw SQL, which takes no fragment or statement until its type is written by hand, in `.returns()` or `.returnsRow()`: a type the user declares is not one Prisma infers. Prisma's typed SQL is Prisma 7's TypedSQL, a column of its own, which Prisma 8 dropped.
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { gitDelta, gitInit, sh, workdir } from "./lib.ts";
import { ormTool, projectDir, root, versionOf, type Entry } from "./orm.ts";

const build = (query: string) => `{ const query = ${query}; return db.query(query.build()); }`;
const fragment = (table: string, sql: string, type: string, select = "") => ({ code: build(`${table}${select}.select('v', (f, fns) => fns.raw\`${sql}\`.returns(${type}))`), declared: true as const });
// The probe's own SQL as a whole statement, each parameter a template value and each column's type named.
const statement = (row: string) => (sql: string) => ({ code: build(`db.raw.sql\`${sql.replace(/\$(\d+)/g, "$${$$$1}")}\`.returnsRow(${row})`), declared: true as const });
const orNull = (type: string) => `{ codecId: '${type}', nullable: true }`;

const LEFT = `users.outerLeftJoin(posts, (f, fns) => fns.eq(f.posts.author_id, f.users.id)).select((f) => ({ name: f.users.name, title: f.posts.title }))`;
const queries: Record<string, Entry> = {
  "outer-joins:left": build(LEFT),
  "outer-joins:left-sorted": build(`${LEFT}.orderBy((f) => f.posts.title)`),
  "outer-joins:left-where": build(`${LEFT}.where((f, fns) => fns.eq(f.users.id, $1))`),
  "outer-joins:left-narrowed": build(`${LEFT}.where((f, fns) => fns.gt(f.posts.score, 0))`),
  "outer-joins:left-subquery": build("users.outerLeftJoin(posts.select('author_id', 'title').as('x'), (f, fns) => fns.eq(f.x.author_id, f.users.id)).select((f) => ({ name: f.users.name, title: f.x.title }))"),
  "outer-joins:right": build("posts.outerRightJoin(users, (f, fns) => fns.eq(f.users.id, f.posts.author_id)).select((f) => ({ name: f.users.name, title: f.posts.title }))"),
  "outer-joins:full": build("users.outerFullJoin(posts, (f, fns) => fns.eq(f.posts.author_id, f.users.id)).select((f) => ({ name: f.users.name, title: f.posts.title }))"),

  "expressions:count": "db.orm.public.Posts.aggregate((agg) => ({ v: agg.count() }))",
  "expressions:max": "db.orm.public.Posts.aggregate((agg) => ({ v: agg.max('id') }))",
  "expressions:sum": "db.orm.public.Posts.aggregate((agg) => ({ v: agg.sum('score') }))",
  "expressions:coalesce": fragment("users", "coalesce(${f.nickname}, 'x')", "'pg/text@1'"),
  "expressions:concat": fragment("users", "${f.name} || '!'", "'pg/text@1'"),
  "expressions:concat-nullable": fragment("users", "${f.nickname} || '!'", orNull("pg/text@1")),
  "expressions:upper": fragment("users", "upper(${f.name})", "'pg/text@1'"),
  "expressions:upper-nullable": fragment("users", "upper(${f.nickname})", orNull("pg/text@1")),
  "expressions:add": build("posts.select('v', (f, fns) => fns.add(f.id, 1))"),
  "expressions:add-nullable": build("posts.select('v', (f, fns) => fns.add(f.score, 1))"),
  "expressions:nullif": fragment("users", "nullif(${f.name}, 'x')", orNull("pg/text@1")),
  "expressions:case-no-else": fragment("users", "case when ${f.id} > 0 then ${f.name} end", orNull("pg/text@1")),
  "expressions:is-null": fragment("users", "${f.nickname} is null", "'pg/bool@1'"),
  "expressions:subquery-count": statement("{ v: 'pg/int8@1' }"),
  "expressions:exists": build("users.select('v', (f, fns) => fns.exists(posts.select('id')))"),
  "expressions:row-number": fragment("users", "row_number() over (order by ${f.id})", "'pg/int8@1'"),
  "expressions:lag": fragment("users", "lag(${f.id}) over (order by ${f.id})", orNull("pg/int4@1")),
  "expressions:union": statement(`{ v: ${orNull("pg/int4@1")} }`),
  "expressions:grouped-max": build("posts.select('v', (f, fns) => fns.max(f.id)).groupBy('author_id')"),

  "parameter-types:eq-int": build(`users.select('name').where((f, fns) => fns.eq(f.id, $1))`),
  "parameter-types:eq-text": build(`users.select('id').where((f, fns) => fns.eq(f.name, $1))`),
  "parameter-types:insert": "db.execute(posts.insert([{ id: $1, author_id: $2, title: $3, score: $4 }]).build())",
  "parameter-types:limit": build(`users.select('id').limit($1)`),
  "parameter-types:like": "db.orm.public.Users.select('id').where((u) => u.name.like($1)).all()",
  "parameter-types:uuid": build(`users.select('id').where((f, fns) => fns.eq(f.external_id, $1))`),
  "parameter-types:timestamp": build(`posts.select('id').where((f, fns) => fns.gt(f.created_at, $1))`),

  "parameter-nullability:insert": "db.execute(users.insert([{ id: $1, email: $2, name: $3, nickname: $4 }]).build())",
  "parameter-nullability:update": "db.orm.public.Users.where((u) => u.id.eq($2)).updateFirst({ nickname: $1 })",
  "parameter-nullability:eq-key": "db.orm.public.Users.select('name').where((u) => u.id.eq($1)).all()",
  // In a Prisma filter, null means `is null`, a query that is right to write: there is no `= $1` that should refuse it.
  "parameter-nullability:eq-nullable": null,

  // Rows nested in a row are a relation's `include`, an empty array where there are none.
  "json-shapes:object": { code: "db.orm.public.Posts.select('id').include('author', (a) => a.select('id', 'name')).all()", pick: "author" },
  "json-shapes:aggregate": { code: "db.orm.public.Users.select('id').include('posts', (p) => p.select('id', 'title')).all()", pick: "posts" },
  "json-shapes:grouped-aggregate": { code: "db.orm.public.Users.select('name').include('posts', (p) => p.select('id', 'title')).where((u) => u.posts.some()).all()", paths: { name: "name", v: "posts" } },
  "json-shapes:correlated-rows": { code: "db.orm.public.Users.select('name').include('posts').all()", paths: { name: "name", v: "posts" }, neverNull: ["v"] },

  "json-schema:column": build("events.select('payload')"),
  "json-schema:parameter": "db.execute(events.insert([{ id: $1, payload: $2 }]).build())",

  "aggregates:grouped-count": build("posts.select('author_id').select('n', (f, fns) => fns.count()).groupBy('author_id')"),
  "aggregates:grouped-min": build("posts.select('author_id').select('v', (f, fns) => fns.min(f.title)).groupBy('author_id')"),
  "aggregates:having": build("posts.select('author_id').select('v', (f, fns) => fns.sum(f.score)).groupBy('author_id').having((f, fns) => fns.gt(fns.count(), 1))"),
  "aggregates:avg": "db.orm.public.Posts.aggregate((agg) => ({ v: agg.avg('score') }))",
  // Prisma counts rows, or a column's non-null values, but not its distinct values.
  "aggregates:count-distinct": fragment("posts", "count(distinct ${f.author_id})", "'pg/int8@1'"),

  // Prisma has no window functions: each is a raw fragment.
  "windows:row-number": fragment("posts", "row_number() over (partition by ${f.author_id} order by ${f.id})", "'pg/int8@1'", ".select('id')"),
  "windows:rank": fragment("posts", "rank() over (order by ${f.score})", "'pg/int8@1'", ".select('id')"),
  "windows:running-sum": fragment("posts", "sum(${f.score}) over (partition by ${f.author_id} order by ${f.id})", orNull("pg/int8@1"), ".select('id')"),
  "windows:lag": fragment("posts", "lag(${f.title}) over (order by ${f.id})", orNull("pg/text@1"), ".select('id')"),

  "subqueries:dashboard": statement("{ user_count: 'pg/int4@1', recent_posts: 'pg/jsonb@1' }"),
  "subqueries:lateral-latest": build("users.outerLateralJoin('p', (lateral) => lateral.from(posts).select((f) => ({ title: f.posts.title, score: f.posts.score })).where((f, fns) => fns.eq(f.posts.author_id, f.users.id)).orderBy((f) => f.posts.created_at, { direction: 'desc' }).limit(1)).select((f) => ({ name: f.users.name, title: f.p.title, score: f.p.score }))"),
  "subqueries:scalar-count": { code: "db.orm.public.Users.select('name').include('posts', (p) => p.count()).all()", paths: { name: "name", v: "posts" } },
  "subqueries:scalar-max": { code: "db.orm.public.Users.select('name').include('posts', (p) => p.max('title')).all()", paths: { name: "name", v: "posts" } },
  "subqueries:exists": build("users.select('name').select('v', (f, fns) => fns.exists(posts.select('id').where((p, inner) => inner.eq(p.posts.author_id, f.users.id))))"),
  "subqueries:in": build("users.select('name').where((f, fns) => fns.in(f.id, posts.select('author_id')))"),
  // A subquery is only ever joined, never selected from.
  "subqueries:derived": statement("{ author_id: 'pg/int4@1', n: 'pg/int8@1' }"),

  // Prisma has no WITH and no set operations: each query is a raw statement.
  "with-queries:join": statement("{ name: 'pg/text@1', n: 'pg/int8@1' }"),
  "with-queries:left-join": statement(`{ name: 'pg/text@1', n: ${orNull("pg/int8@1")} }`),
  "with-queries:recursive": statement("{ n: 'pg/int4@1' }"),

  "set-operations:union": statement("{ v: 'pg/text@1' }"),
  "set-operations:union-nullable": statement(`{ v: ${orNull("pg/text@1")} }`),
  "set-operations:union-widening": statement(`{ v: ${orNull("pg/int4@1")} }`),
  "set-operations:except": statement("{ v: 'pg/int4@1' }"),

  "returning:insert": build(`posts.insert([{ id: $1, author_id: $2, title: $3 }]).returning('id', 'score')`),
  "returning:update": build(`users.update({ nickname: $1 }).where((f, fns) => fns.eq(f.id, $2)).returning('name', 'nickname')`),
  "returning:update-narrowed": build(`users.update({ nickname: 'anon' }).where((f, fns) => fns.eq(f.id, $1)).returning('nickname')`),
  "returning:delete": build(`posts.delete().where((f, fns) => fns.eq(f.id, $1)).returning('title')`),
  "returning:upsert": "db.orm.public.Users.select('id', 'nickname').upsert({ create: { id: $1, email: $2, name: $3 }, update: { name: $3 } })",

  "enums:column": build("users.select('role')"),
  "enums:derived": statement("{ r: users.columns.role }"),
  "enums:check-union": build("tickets.select('status')"),
  "enums:literal-union": statement("{ kind: 'pg/text@1', label: 'pg/text@1' }"),

  "smoke:smoke": build("users.select('id', 'name')"),
};

export const prisma = ormTool({
  id: "prisma",
  name: "Prisma",
  version: versionOf("prisma"),
  // Prisma 8 is stable on Postgres; its MySQL and SQLite packages are early access prereleases (`8.0.1-ea.0`).
  dbs: ["postgres"],
  supportNotes: { mysql: "Prisma 8 supports it in early access.", sqlite: "Prisma 8 supports it in early access." },
  cardinalityNote: "Each call picks how many rows it takes: `all` returns an array, and `first` at most one row.",
  queries,
  raw: /\bfns\.raw`|\bdb\.raw\.sql`/,
  compilerOptions: { types: ["node"], resolveJsonModule: true },
  project(_db, urls) {
    const dir = workdir("prisma");
    projectDir(dir);
    mkdirSync(join(dir, "prisma"));
    writeFileSync(join(dir, "prisma.config.ts"), 'import { definePrismaConfig } from "prisma/config";\nimport { defineConfig as ormConfig } from "@prisma/orm-postgres/config";\nexport default definePrismaConfig({ orm: ormConfig({ contract: "./prisma/contract.prisma", db: { connection: process.env["DATABASE_URL"]! } }), skills: { check: false } });\n');
    gitInit(dir);
    for (const args of [["contract", "infer", "--output", "./prisma/contract.prisma"], ["contract", "emit"]]) {
      const r = sh("node", [join(root, "node_modules/prisma/dist/prisma.js"), ...args], { cwd: dir, env: { DATABASE_URL: urls.postgres } });
      if (r.status !== 0) throw new Error(`prisma ${args.join(" ")}: ${r.all}`);
    }
    const wrote = gitDelta(dir);
    const prelude = [
      `import postgres from "@prisma/orm-postgres/runtime";`,
      `import { contractFromJson } from "@prisma/orm-postgres/static";`,
      `import type { Contract } from "./prisma/contract.d.js";`,
      `import contractJson from "./prisma/contract.json" with { type: "json" };`,
      `const db = postgres({ contract: contractFromJson<Contract>(contractJson), url: "" });`,
      `const { users, posts, events, tickets } = db.sql.public;`,
    ].join("\n");
    return { dir, prelude, wrote };
  },
});
