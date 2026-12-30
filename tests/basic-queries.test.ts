// The queries every app writes, held to one answer on every database: BASICS says what each returns, once, and how each database writes it. A database that answers otherwise carries its own answer in the table with the reason, and a new one (a `Dialect` the table has no answer for) fails the type check until it has one for each query.
//
// Each query runs through its module's `.run()` on a real server, and what comes back is held to the table and, by TypeScript, to the types its declaration gives.
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, realpathSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import type { Dialect } from "../src/definition.ts";
import { sqlModule } from "../src/loader.ts";
import { DRIVERS, MODULE, ROOT, clickhouseDatabase, clickhouseLive, closeSessions, declarations, mysqlDatabase, mysqlLive, pgLive, postgresDatabase, sqlserverDatabase, sqlserverLive } from "./helpers.ts";
import { imported, on } from "./run.ts";

/** What a query gives: how many rows its module says, the type of one, and what `.run()` returns; and, where the query is there to show it, the type its parameters take. */
type Answer = { returns: "one" | "maybeOne" | "many"; row: string; value: unknown; takes?: string };

/** A query as a database writes it, or its own answer to it: what differs from the others', and why. One with no `sql` can't be written there, and one with `unordered` gives that column's list in any order. */
type Written = string | ({ because: string; sql?: string; unordered?: "orders" } & Partial<Answer>);

type Basic = Answer & { name: string; params?: object; on: Record<Dialect, Written> };

const NO_KEY = "ClickHouse keeps no key unique, so any number of rows may share one";
const EXACT_NAMES = "ClickHouse tells names apart by their case";
const NO_RETURNING = "MySQL returns no row a write touched";
const NO_ROW_BACK = "ClickHouse returns no row a write touched";

const BASICS: Basic[] = [
  {
    name: "one row by its primary key",
    params: { id: 1 },
    returns: "maybeOne",
    row: "{ id: number; email: string }",
    value: { id: 1, email: "ada@example.com" },
    on: {
      postgres: "select id, email from customers where id = :id",
      mysql: "select id, email from customers where id = :id",
      sqlite: "select id, email from customers where id = :id",
      sqlserver: "select id, email from customers where id = :id",
      clickhouse: { sql: "select id, email from customers where id = {id: Int32}", returns: "many", value: [{ id: 1, email: "ada@example.com" }], because: NO_KEY },
    },
  },
  {
    name: "no row by its primary key",
    params: { id: 9 },
    returns: "maybeOne",
    row: "{ id: number; email: string }",
    value: null,
    on: {
      postgres: "select id, email from customers where id = :id",
      mysql: "select id, email from customers where id = :id",
      sqlite: "select id, email from customers where id = :id",
      sqlserver: "select id, email from customers where id = :id",
      clickhouse: { sql: "select id, email from customers where id = {id: Int32}", returns: "many", value: [], because: NO_KEY },
    },
  },
  {
    name: "one row by a unique column",
    params: { email: "ada@example.com" },
    returns: "maybeOne",
    row: "{ id: number; nickname: string | null }",
    value: { id: 1, nickname: null },
    on: {
      postgres: "select id, nickname from customers where email = :email",
      mysql: "select id, nickname from customers where email = :email",
      sqlite: "select id, nickname from customers where email = :email",
      sqlserver: "select id, nickname from customers where email = :email",
      clickhouse: { sql: "select id, nickname from customers where email = {email: String}", returns: "many", value: [{ id: 1, nickname: null }], because: NO_KEY },
    },
  },
  {
    name: "a join on keys that finds one row",
    params: { id: 10 },
    returns: "maybeOne",
    row: "{ id: number; email: string }",
    value: { id: 10, email: "ada@example.com" },
    on: {
      postgres: "select o.id, c.email from orders o join customers c on c.id = o.customer_id where o.id = :id",
      mysql: "select o.id, c.email from orders o join customers c on c.id = o.customer_id where o.id = :id",
      sqlite: "select o.id, c.email from orders o join customers c on c.id = o.customer_id where o.id = :id",
      sqlserver: "select o.id, c.email from orders o join customers c on c.id = o.customer_id where o.id = :id",
      clickhouse: { sql: "select o.id, c.email from orders o join customers c on c.id = o.customer_id where o.id = {id: Int32}", returns: "many", value: [{ id: 10, email: "ada@example.com" }], because: NO_KEY },
    },
  },
  {
    name: "one row by a unique column of the rows not deleted",
    params: { email: "ada@example.com" },
    returns: "maybeOne",
    row: "{ id: number }",
    value: { id: 2 },
    on: {
      postgres: "select id from members where email = :email and deleted_at is null",
      mysql: { sql: "select id from members where email = :email and deleted_at is null", returns: "many", value: [{ id: 2 }], because: "MySQL has no unique index with a WHERE" },
      sqlite: "select id from members where email = :email and deleted_at is null",
      sqlserver: "select id from members where email = :email and deleted_at is null",
      clickhouse: { sql: "select id from members where email = {email: String} and deleted_at is null", returns: "many", value: [{ id: 2 }], because: NO_KEY },
    },
  },
  {
    name: "one row by its primary key, named in another case",
    params: { id: 1 },
    returns: "maybeOne",
    row: "{ id: number; email: string }",
    value: { id: 1, email: "ada@example.com" },
    on: {
      postgres: "select id, email from customers where ID = :id",
      mysql: "select id, email from customers where ID = :id",
      sqlite: "select id, email from customers where ID = :id",
      sqlserver: "select id, email from customers where ID = :id",
      clickhouse: { because: EXACT_NAMES },
    },
  },
  {
    name: "a join on keys, named in another case",
    params: { id: 10 },
    returns: "maybeOne",
    row: "{ id: number; email: string }",
    value: { id: 10, email: "ada@example.com" },
    on: {
      postgres: "select o.id, c.email from orders o join customers c on c.Id = o.Customer_Id where o.ID = :id",
      mysql: "select o.id, c.email from orders o join customers c on c.Id = o.Customer_Id where o.ID = :id",
      sqlite: "select o.id, c.email from orders o join customers c on c.Id = o.Customer_Id where o.ID = :id",
      sqlserver: "select o.id, c.email from orders O join customers C on c.Id = o.Customer_Id where o.ID = :id",
      clickhouse: { because: EXACT_NAMES },
    },
  },
  {
    name: "a left join",
    returns: "many",
    row: "{ id: number; total: number | null }",
    value: [{ id: 1, total: 5 }, { id: 1, total: 7 }, { id: 2, total: null }],
    on: {
      postgres: "select c.id, o.total from customers c left join orders o on o.customer_id = c.id order by c.id, o.total",
      mysql: "select c.id, o.total from customers c left join orders o on o.customer_id = c.id order by c.id, o.total",
      sqlite: "select c.id, o.total from customers c left join orders o on o.customer_id = c.id order by c.id, o.total",
      sqlserver: "select c.id, o.total from customers c left join orders o on o.customer_id = c.id order by c.id, o.total",
      clickhouse: { sql: "select c.id, o.total from customers c left join orders o on o.customer_id = c.id order by c.id, o.total", row: "{ id: number; total: number }", value: [{ id: 1, total: 5 }, { id: 1, total: 7 }, { id: 2, total: 0 }], because: "ClickHouse fills the columns of a row it finds no match for with their types' defaults, not NULL, unless join_use_nulls is on" },
    },
  },
  {
    name: "a count and a sum over no rows",
    params: { customer: 2 },
    returns: "one",
    row: "{ n: number; total: number | null }",
    value: { n: 0, total: null },
    on: {
      postgres: { sql: "select count(*) as n, sum(total) as total from orders where customer_id = :customer", row: "{ n: bigint; total: bigint | null }", value: { n: 0n, total: null }, because: "Postgres counts, and sums integers, as a bigint" },
      mysql: { sql: "select count(*) as n, sum(total) as total from orders where customer_id = :customer", row: "{ n: bigint; total: string | null }", value: { n: 0n, total: null }, because: "MySQL counts as a bigint, and sums integers as a DECIMAL, whose exact digits a string holds" },
      sqlite: "select count(*) as n, sum(total) as total from orders where customer_id = :customer",
      sqlserver: "select count(*) as n, sum(total) as total from orders where customer_id = :customer",
      clickhouse: { sql: "select count(*) as n, sum(total) as total from orders where customer_id = {customer: Int32}", row: "{ n: bigint; total: bigint }", value: { n: 0n, total: 0n }, because: "ClickHouse counts and sums as 64-bit integers, and the sum of no rows is 0, not NULL" },
    },
  },
  {
    name: "the first row",
    returns: "maybeOne",
    row: "{ id: number }",
    value: { id: 10 },
    on: {
      postgres: "select id from orders order by id limit 1",
      mysql: "select id from orders order by id limit 1",
      sqlite: "select id from orders order by id limit 1",
      sqlserver: "select top 1 id from orders order by id",
      clickhouse: "select id from orders order by id limit 1",
    },
  },
  {
    name: "an insert that returns its row",
    params: { id: 3, email: "grace@example.com" },
    returns: "one",
    row: "{ id: number; nickname: string | null }",
    value: { id: 3, nickname: null },
    on: {
      postgres: "insert into customers (id, email) values (:id, :email) returning id, nickname",
      mysql: { because: NO_RETURNING },
      sqlite: "insert into customers (id, email) values (:id, :email) returning id, nickname",
      sqlserver: "insert into customers (id, email) output inserted.id, inserted.nickname values (:id, :email)",
      clickhouse: { because: NO_ROW_BACK },
    },
  },
  {
    name: "an update by a key that returns its row",
    params: { id: 3, email: "hopper@example.com" },
    returns: "maybeOne",
    row: "{ id: number; email: string }",
    value: { id: 3, email: "hopper@example.com" },
    on: {
      postgres: "update customers set email = :email where id = :id returning id, email",
      mysql: { because: NO_RETURNING },
      sqlite: "update customers set email = :email where id = :id returning id, email",
      sqlserver: "update customers set email = :email output inserted.id, inserted.email where id = :id",
      clickhouse: { because: NO_ROW_BACK },
    },
  },
  {
    name: "a delete by a key that returns its row",
    params: { id: 3 },
    returns: "maybeOne",
    row: "{ id: number }",
    value: { id: 3 },
    on: {
      postgres: "delete from customers where id = :id returning id",
      mysql: { because: NO_RETURNING },
      sqlite: "delete from customers where id = :id returning id",
      sqlserver: "delete from customers output deleted.id where id = :id",
      clickhouse: { because: NO_ROW_BACK },
    },
  },
  {
    name: "a coalesce that ends in a value",
    returns: "many",
    row: "{ id: number; name: string }",
    value: [{ id: 1, name: "ada@example.com" }, { id: 2, name: "Bob" }],
    on: {
      postgres: "select id, coalesce(nickname, email) as name from customers order by id",
      mysql: "select id, coalesce(nickname, email) as name from customers order by id",
      sqlite: "select id, coalesce(nickname, email) as name from customers order by id",
      sqlserver: "select id, coalesce(nickname, email) as name from customers order by id",
      clickhouse: "select id, coalesce(nickname, email) as name from customers order by id",
    },
  },
  {
    name: "a JSON list of each row's children",
    returns: "many",
    row: "{ id: number; orders: { id: number; total: number }[] }",
    value: [{ id: 1, orders: [{ id: 10, total: 5 }, { id: 11, total: 7 }] }, { id: 2, orders: [] }],
    on: {
      postgres: "select c.id, (select coalesce(json_agg(json_build_object('id', o.id, 'total', o.total) order by o.id), '[]') from orders o where o.customer_id = c.id) as orders from customers c order by c.id",
      mysql: { sql: "select c.id, (select coalesce(json_arrayagg(json_object('id', o.id, 'total', o.total)), json_array()) from orders o where o.customer_id = c.id) as orders from customers c order by c.id", unordered: "orders", because: "MySQL's json_arrayagg takes no order" },
      sqlite: "select c.id, (select json_group_array(json_object('id', o.id, 'total', o.total) order by o.id) from orders o where o.customer_id = c.id) as orders from customers c order by c.id",
      sqlserver: "select c.id, isnull((select o.id, o.total from orders o where o.customer_id = c.id order by o.id for json path), '[]') as orders from customers c order by c.id",
      clickhouse: { sql: "select c.id, o.orders from customers c left join (select customer_id, groupArray(cast(tuple(id, total), 'Tuple(id Int32, total Int32)')) as orders from orders group by customer_id) o on o.customer_id = c.id order by c.id", unordered: "orders", because: "ClickHouse's groupArray takes no order" },
    },
  },
  {
    name: "whether each row is in a subquery, and whether one exists",
    returns: "many",
    row: "{ id: number; ordered: boolean; paid: boolean }",
    value: [{ id: 1, ordered: true, paid: true }, { id: 2, ordered: false, paid: false }],
    on: {
      postgres: "select id, id in (select customer_id from orders) as ordered, exists (select 1 from orders o where o.customer_id = c.id and o.status = 'paid') as paid from customers c order by id",
      mysql: "select id, id in (select customer_id from orders) as ordered, exists (select 1 from orders o where o.customer_id = c.id and o.status = 'paid') as paid from customers c order by id",
      sqlite: "select id, id in (select customer_id from orders) as ordered, exists (select 1 from orders o where o.customer_id = c.id and o.status = 'paid') as paid from customers c order by id",
      sqlserver: { because: "SQL Server selects no condition, only a case over one" },
      clickhouse: { because: "ClickHouse's IN is a number, and its EXISTS reads no row around it" },
    },
  },
  {
    name: "a column a check limits to a list",
    params: { id: 10 },
    returns: "maybeOne",
    row: `{ status: "open" | "paid" }`,
    value: { status: "paid" },
    on: {
      postgres: "select status from orders where id = :id",
      mysql: "select status from orders where id = :id",
      sqlite: "select status from orders where id = :id",
      sqlserver: { sql: "select status from orders where id = :id", row: "{ status: string }", because: "SQL Server compares text without the spaces it ends in, under every collation, so the check lets 'open ' in" },
      clickhouse: { sql: "select status from orders where id = {id: Int32}", returns: "many", value: [{ status: "paid" }], because: NO_KEY },
    },
  },
  {
    name: "a filter by a column a check limits to a list",
    params: { status: "paid" },
    takes: `{ status: "open" | "paid" }`,
    returns: "many",
    row: "{ id: number }",
    value: [{ id: 10 }],
    on: {
      postgres: "select id from orders where status = :status",
      mysql: "select id from orders where status = :status",
      sqlite: "select id from orders where status = :status",
      sqlserver: { sql: "select id from orders where status = :status", takes: "{ status: string }", because: "SQL Server's check lets 'open ' in" },
      clickhouse: { sql: "select id from orders where status = {status: String}", takes: "{ status: string }", because: "ClickHouse's parameters declare their type" },
    },
  },
  {
    name: "a filter that leaves one value of a list",
    returns: "many",
    row: `{ id: number; status: "paid" }`,
    value: [{ id: 10, status: "paid" }],
    on: {
      postgres: "select id, status from orders where status = 'paid'",
      mysql: "select id, status from orders where status = 'paid'",
      sqlite: "select id, status from orders where status = 'paid'",
      sqlserver: { sql: "select id, status from orders where status = 'paid'", row: "{ id: number; status: string }", because: "SQL Server's check lets 'open ' in" },
      clickhouse: { sql: "select id, status from orders where status = 'paid'", row: `{ id: number; status: "open" | "paid" }`, because: "an enum column keeps each of its labels" },
    },
  },
];

const ROWS = `
insert into customers (id, email, nickname) values (1, 'ada@example.com', null), (2, 'bob@example.com', 'Bob');
insert into orders (id, customer_id, total, status) values (10, 1, 5, 'paid'), (11, 1, 7, 'open');
insert into members (id, email, deleted_at) values (1, 'ada@example.com', 20261201), (2, 'ada@example.com', null);`;
/** The usual unique column of a table whose rows are marked deleted rather than removed, where a database has an index for it. */
const LIVE = "create unique index members_live on members (email) where deleted_at is null;";
const tables = (int: string, text: string, status: string, end = "") => `
create table customers (id ${int} not null primary key, email ${text} not null unique, nickname ${text})${end};
create table orders (id ${int} not null primary key, customer_id ${int} not null references customers (id), total ${int} not null, status ${status} not null)${end};
create table members (id ${int} not null primary key, email ${text} not null, deleted_at ${int})${end};${ROWS}`;
const LISTED = "varchar(10) check (status in ('open', 'paid'))";

/** Each database: why its queries can't run here, if they can't, and a database of the test's own with the tables. */
const DATABASES: Record<Dialect, { skip: string | false; open: () => Promise<{ url: string; client: any; close: () => unknown }> }> = {
  postgres: {
    skip: pgLive,
    async open() {
      const db = await postgresDatabase("reylo_basic", tables("int", "varchar(100)", LISTED) + LIVE);
      return { url: db.url, client: db.sql, close: () => db.drop() };
    },
  },
  mysql: {
    skip: mysqlLive,
    async open() {
      // MySQL's usual collations let 'OPEN' through a check of 'open', which would store it so; an enum stores its own 'open'.
      const db = await mysqlDatabase("reylo_basic", tables("int", "varchar(100)", "enum('open', 'paid')"));
      return { url: db.url, client: db.db, close: () => db.drop() };
    },
  },
  sqlite: {
    skip: false,
    async open() {
      const file = join(mkdtempSync(join(tmpdir(), "reylo-basic-db-")), "app.db");
      const client = new DatabaseSync(file);
      client.exec(tables("integer", "text", "text check (status in ('open', 'paid'))", " strict") + LIVE);
      return { url: `file:${file}`, client, close: () => client.close() };
    },
  },
  sqlserver: {
    skip: sqlserverLive,
    async open() {
      const db = await sqlserverDatabase("reylo_basic", tables("int", "nvarchar(100)", LISTED) + LIVE, {}, "SQL_Latin1_General_CP1_CI_AS");
      return { url: db.url, client: db.pool, close: () => db.drop() };
    },
  },
  clickhouse: {
    skip: clickhouseLive,
    async open() {
      const db = await clickhouseDatabase("reylo_basic", `
create table customers (id Int32, email String, nickname Nullable(String)) engine = MergeTree order by id;
create table orders (id Int32, customer_id Int32, total Int32, status Enum8('open' = 1, 'paid' = 2)) engine = MergeTree order by id;
create table members (id Int32, email String, deleted_at Nullable(Int32)) engine = MergeTree order by id;${ROWS}`);
      return { url: db.url, client: db.client, close: () => db.drop() };
    },
  },
};

/** The rows a driver returns, as plain objects. */
const plain = (v: unknown): unknown => (Array.isArray(v) ? v.map(plain) : v !== null && typeof v === "object" ? Object.fromEntries(Object.entries(v).map(([k, x]) => [k, plain(x)])) : v);

/** A value as the TypeScript that writes it. */
const literal = (v: unknown): string => (typeof v === "bigint" ? `${v}n` : Array.isArray(v) ? `[${v.map(literal).join(", ")}]` : v !== null && typeof v === "object" ? `{ ${Object.entries(v).map(([k, x]) => `${JSON.stringify(k)}: ${literal(x)}`).join(", ")} }` : v === undefined ? "undefined" : JSON.stringify(v));

for (const [dialect, { skip, open }] of Object.entries(DATABASES) as [Dialect, (typeof DATABASES)[Dialect]][]) {
  test(`the queries every app writes, on ${dialect}`, { skip, timeout: 120_000 }, async () => {
    const root = realpathSync(mkdtempSync(join(tmpdir(), "reylo-basic-")));
    const { url, client, close } = await open();
    try {
      writeFileSync(join(root, "package.json"), `{ "type": "module" }`);
      writeFileSync(join(root, ".env"), `DATABASE_URL=${url}\n`);
      mkdirSync(join(root, "node_modules"));
      symlinkSync(ROOT, join(root, "node_modules", "reylo"));
      if (dialect === "sqlserver") symlinkSync(join(DRIVERS, "mssql"), join(root, "node_modules", "mssql"));

      const queries = BASICS.flatMap((basic, i) => {
        const written = basic.on[dialect];
        const own = typeof written === "string" ? { sql: written } : written;
        return own.sql === undefined ? [] : [{ unordered: undefined, ...basic, ...own, sql: own.sql, file: `q${i}.sql` }];
      });
      const declared = await declarations(root, Object.fromEntries(queries.map((q) => [q.file, q.sql])));
      const found: Record<string, Answer> = {};
      const checks: string[] = [];
      for (const { name, file, sql, params, unordered, takes } of queries) {
        const text = declared[file]!;
        // An ID column's brand names its key, which each database spells its own way, and only some have one: the type under it is what they share.
        const type = (name: "Row" | "Params") => new RegExp(`^export type ${name} = ([\\s\\S]*?);\n(?=/\\*\\*|export |declare )`, "m").exec(text)![1]!.replace(/\bId<([^,<>]+), "[^"]*">/g, "$1");
        const row = type("Row");
        const returns = /^declare const [\w$]+: Query<[\s\S]*?, "(one|maybeOne|many)", /m.exec(text)![1] as Answer["returns"];
        const { code } = await sqlModule(join(root, file), sql);
        const module = join(root, `${file}.mjs`);
        writeFileSync(module, code.replace(`from "reylo/module"`, `from ${JSON.stringify(MODULE)}`));
        const value = plain(await on(client).run(await imported(module), params ?? {}));
        if (unordered) for (const row of value as { orders: { id: number }[] }[]) row[unordered].sort((a, b) => a.id - b.id);
        found[name] = { returns, row, value, ...(takes === undefined ? {} : { takes: type("Params") }) };
        // The value `.run()` returned, as a literal of the type its declaration promises.
        checks.push(`export const ${file.slice(0, -4)}: ${returns === "many" ? `(${row})[]` : returns === "maybeOne" ? `${row} | null` : row} = ${literal(value)};`);
      }
      assert.deepEqual(found, Object.fromEntries(queries.map(({ name, returns, row, value, takes }) => [name, { returns, row, value, ...(takes === undefined ? {} : { takes }) }])));

      writeFileSync(join(root, "values.ts"), checks.join("\n"));
      const tsc = spawnSync(process.execPath, [join(ROOT, "node_modules", "typescript", "bin", "tsc"), "--strict", "--noEmit", "--target", "esnext", "--types", "", "values.ts"], { cwd: root, encoding: "utf8" });
      assert.equal(tsc.status, 0, `${tsc.stdout}\n${checks.join("\n")}`);
    } finally {
      await closeSessions();
      await close();
    }
  });
}

test("a database that answers a basic query otherwise differs in what it says, and says why", () => {
  for (const { name, on: writings, ...common } of BASICS) {
    for (const [dialect, written] of Object.entries(writings)) {
      if (typeof written === "string" || written.sql === undefined) continue;
      const { sql: _, because, unordered, ...own } = written;
      assert.ok(because && (unordered || Object.keys(own).length > 0), `${dialect}: ${name}`);
      for (const key of Object.keys(own) as (keyof Answer)[]) assert.notDeepEqual(own[key], common[key], `${dialect} answers "${name}" as the others do: ${key}`);
    }
  }
});
