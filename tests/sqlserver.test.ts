import { test } from "node:test";
import assert from "node:assert/strict";
import { createSocket } from "node:dgram";
import { mkdirSync, mkdtempSync, realpathSync, symlinkSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { connect, createServer, type AddressInfo, type Socket } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Session } from "../src/analyze.ts";
import { bytesIn } from "../src/checks.ts";
import { sqlModule } from "../src/loader.ts";
import { defineQuery } from "../src/index.ts";
import { mssqlWriteWhole } from "../src/module.ts";
import { DRIVERS, INDEX, ROOT, declarations, sqlserverDatabase, sqlserverLive, transform } from "./helpers.ts";
import { defineTest, imported, on } from "./run.ts";

// SQL Server end to end, on the throwaway server REYLO_TEST_SQLSERVER names, each test in a database
// of its own: the types the content mapper writes for a statement, read from the server, and the
// rows its module's `.run()` returns on `mssql` (lab/drivers), one representation per SQL type
// (src/values.ts). A decimal's and a datetimeoffset's exact value needs tedious's `decimalAsString`
// and `offsetMinutes`: where the installed tedious has them each test checks the values, and where
// it lacks them, the refusal that names them.

function project(url: string): string {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "reylo-sqlserver-")));
  writeFileSync(join(root, "package.json"), `{ "type": "module" }`);
  writeFileSync(join(root, ".env"), `DATABASE_URL=${url}\n`);
  mkdirSync(join(root, "node_modules"), { recursive: true });
  symlinkSync(join(DRIVERS, "mssql"), join(root, "node_modules", "mssql"));
  symlinkSync(ROOT, join(root, "node_modules", "reylo"));
  return root;
}

/** The module a build step writes for `sql` in `root`, imported. */
async function built(root: string, name: string, sql: string) {
  const file = join(root, `${name}.sql`);
  writeFileSync(file, sql);
  try {
    const { code } = await sqlModule(file, sql);
    const out = join(root, `${name}.mjs`);
    writeFileSync(out, code.replace(`from "reylo"`, `from ${JSON.stringify(INDEX)}`));
    return await imported(out);
  } finally {
    for (const session of Session.opened()) await session.close();
  }
}

/** The `Params` and `Row` a declaration exports. */
function types(text: string): { params: string; row: string } {
  const params = /^export type Params = ([\s\S]*?);\nexport type Row/m.exec(text)![1]!;
  const row = /^export type Row = ([\s\S]*?);\n(?=\/\*\*|export )/m.exec(text)![1]!;
  return { params, row };
}

/** Rows compared by value: a Buffer is a Uint8Array, and no value Reylo returns is a Date. */
const plain = (v: unknown): unknown => {
  if (v instanceof Date) throw new assert.AssertionError({ message: `a Date in Reylo's rows: ${v.toISOString()}` });
  return v instanceof Uint8Array ? { bytes: [...v] } : Array.isArray(v) ? v.map(plain) : v !== null && typeof v === "object" ? Object.fromEntries(Object.entries(v).map(([k, x]) => [k, plain(x)])) : v;
};

/** Whether the installed tedious reads a decimal as its exact text with `decimalAsString`, and gives a datetimeoffset's offset. */
async function exactDriver(db: { pool: any }): Promise<boolean> {
  const result = await db.pool.request().query("select cast(1.50 as decimal(3, 2)) as d, cast('2026-01-02T03:04:05+05:30' as datetimeoffset(0)) as o");
  const row = result.recordset[0];
  return typeof row.d === "string" && typeof row.o?.offsetMinutes === "number";
}

const SCHEMA = `create table t (
  id int not null primary key,
  flag bit not null,
  tiny tinyint null, small smallint null, big bigint null,
  amount decimal(12, 4) null, price money null, ratio float null, single real null,
  code char(3) null, label varchar(20) null, title nvarchar(40) null, body nvarchar(max) null,
  raw varbinary(8) null, uid uniqueidentifier null,
  day date null, at time(3) null, stamp datetime2(7) null, zoned datetimeoffset(3) null, legacy datetime null, minute smalldatetime null
);
insert into t values (1, 1, 255, -32768, 9007199254740993, 12345678.1234, 922337203685477.5807, 1.5, 0.25, 'abc', 'hello', N'héllo 😀', N'long', 0x00ff, '6F9619FF-8B86-D011-B42D-00C04FC964FF',
  '0001-01-01', '12:34:56.789', '9999-12-31T23:59:59.9999999', '2026-01-02T03:04:05.123+05:30', '2026-01-02T03:04:05.997', '2026-01-02T03:04:00');
insert into t (id, flag) values (2, 0);`;

const ROW_1 = {
  id: 1, flag: true, tiny: 255, small: -32768, big: 9007199254740993n, amount: "12345678.1234", price: "922337203685477.5807", ratio: 1.5, single: 0.25,
  code: "abc", label: "hello", title: "héllo 😀", body: "long", raw: { bytes: [0, 255] }, uid: "6F9619FF-8B86-D011-B42D-00C04FC964FF",
  day: "0001-01-01", at: "12:34:56.789", stamp: "9999-12-31T23:59:59.9999999", zoned: "2026-01-02T03:04:05.123+05:30", legacy: "2026-01-02T03:04:05.997", minute: "2026-01-02T03:04:00",
};
const ROW_2 = Object.fromEntries(Object.keys(ROW_1).map((k) => [k, k === "id" ? 2 : k === "flag" ? false : null]));

test("SQL Server: a select of every type is typed from the server, and runs on mssql's pool, a transaction and a request", { skip: sqlserverLive, timeout: 120_000 }, async () => {
  const db = await sqlserverDatabase("reylo_sqlserver_types", SCHEMA, { decimalAsString: true });
  try {
    const root = project(db.url);
    const sql = "select * from t where id = :id";
    const out = await declarations(root, { "row.sql": sql });
    assert.deepEqual(types(out["row.sql"]!), {
      params: '{ id: Id<number, "dbo.t.id"> }',
      row: '{ id: Id<number, "dbo.t.id">; flag: boolean; tiny: number | null; small: number | null; big: bigint | null; amount: string | null; price: string | null; ratio: number | null; single: number | null; code: string | null; label: string | null; title: string | null; body: string | null; raw: Uint8Array | null; uid: string | null; day: string | null; at: string | null; stamp: string | null; zoned: string | null; legacy: string | null; minute: string | null }',
    });
    const q = await built(root, "row", sql);
    // T-SQL's own `@name` is a placeholder too, bound by the same name.
    const native = await built(root, "native", "select id, flag, big from t where id = @id");
    assert.deepEqual(plain(await on(db.pool).run(native, { id: 1 })), { id: 1, flag: true, big: 9007199254740993n });
    if (await exactDriver(db)) {
      assert.deepEqual(plain(await on(db.pool).run(q, { id: 1 })), ROW_1);
      assert.deepEqual(plain(await on(db.pool).run(q, { id: 2 })), ROW_2);
      assert.equal(await on(db.pool).run(q, { id: 3 }), null);
      const tx = new db.mssql.Transaction(db.pool);
      await tx.begin();
      assert.deepEqual(plain(await on(tx).run(q, { id: 1 })), ROW_1, "in a transaction");
      await tx.rollback();
      // A request is one statement's, so it is no client.
      await assert.rejects(async () => on(new db.mssql.Request(db.pool)).run(q, { id: 1 }), /takes an mssql ConnectionPool or Transaction, and was given a Request/);
    } else {
      await assert.rejects(async () => on(db.pool).run(q, { id: 1 }), /Column "amount" is a SQL Server decimal, which tedious gave as 12345678\.1234: Reylo returns its exact text, which tedious gives with the pool's options\.decimalAsString set to true\./);
    }
    // A pool that reads decimals as numbers is refused, never rounded.
    const loose = await db.connect({ decimalAsString: false });
    try {
      await assert.rejects(async () => on(loose).run(q, { id: 1 }), /Column "amount" is a SQL Server decimal, which tedious gave as 12345678\.1234/);
      assert.deepEqual(plain(await built(root, "small", "select id, flag, big from t where id = :id").then((s) => on(loose).run(s, { id: 1 }))), { id: 1, flag: true, big: 9007199254740993n });
    } finally {
      await loose.close();
    }
    // A pool that reads dates in the process's time zone is refused.
    const local = await db.connect({ useUTC: false });
    try {
      await assert.rejects(async () => on(local).run(q, { id: 1 }), /Reylo reads SQL Server's dates and times in UTC/);
    } finally {
      await local.close();
    }
  } finally {
    await db.drop();
  }
});

test("SQL Server: a key, its references and the parameters that read and write them share an ID", { skip: sqlserverLive, timeout: 120_000 }, async () => {
  const db = await sqlserverDatabase("reylo_sqlserver_ids", `
    create table people (id int primary key, code int not null unique);
    create table posts (id int primary key, author int null references people(id), tag int references people(code));
    create table pairs (a int, b int, primary key(a,b));
    create table links (id int primary key references posts(id), other int, foreign key(other) references people(id), foreign key(other) references posts(id));
    create table [odd.name] ([key] nvarchar(10) primary key);
    create table changes (
      id int primary key, person int not null references people(id),
      vf datetime2 generated always as row start not null,
      vt datetime2 generated always as row end not null,
      period for system_time (vf, vt)
    ) with (system_versioning = on (history_table = dbo.changes_history));
    create table tickets (n int identity primary key, [identitycol] int not null references people(id));
    create table owners (id uniqueidentifier primary key);
    create table files (id uniqueidentifier rowguidcol primary key, [rowguidcol] uniqueidentifier not null references owners(id));
    insert people values (1, 5), (2, 7);
    insert posts values (10, 1, 5);
    insert tickets ([identitycol]) values (2);
    GO
    create view people_view as select id from people;`);
  try {
    const root = project(db.url);
    const person = 'Id<number, "dbo.people.id">';
    const post = 'Id<number, "dbo.posts.id">';
    const queries = {
      "joined.sql": "select p.id as person, b.id as post, b.author from people p left join posts b on p.id = b.author where p.id in (:a, :b) order by p.id",
      "repeat.sql": "select id, author, tag from dbo.posts where author = :p or :p = author",
      "mixed.sql": "select id from posts where author = :p or id = :p",
      "negated.sql": "select id from posts where author <> :a and id not in (:b, :c) and not (id = :d)",
      "ordinary.sql": "select p.code, b.tag from people p join posts b on b.author = p.id where p.code = :code",
      "casts.sql": "select cast(id as bigint) as k from people where id = cast(:p as int)",
      "composite.sql": "select * from pairs where a = :a and b = :b",
      "ambiguous.sql": "select * from links where id = :id or other = :x",
      "quoted.sql": "select [key] from [odd.name] where [key] = :key",
      "scalar.sql": "select (id) from people",
      "now.sql": "select person from changes where person = :id",
      "past.sql": "select person from changes for system_time as of '2025-01-01' where person = :id",
      "assign.sql": 'update posts set "author" = :id',
      "view.sql": "select v.id as via, p.id as direct from people_view v join people p on p.id = v.id where v.id = :v",
      "view_star.sql": "select v.*, p.id as direct from people_view v join people p on p.id = v.id",
      "write.sql": "insert posts (id, author) output inserted.id, inserted.author values (:id, :author)",
      "edit.sql": "update posts set author = :person output deleted.author as prior, inserted.author as current_author where id = :id",
      "remove.sql": "delete from posts output deleted.id where id = :id",
      "edit_joined.sql": "update b set author = :person output inserted.id, p.id as reader from posts b join people p on p.id = b.author where b.id = :id and p.id <> :other",
      "remove_joined.sql": "delete b from posts b join people p on p.id = b.author where p.id = :person and b.id = :id",
      "cased.sql": "select P.ID as person from People p where ID = :id",
      "bare_join.sql": "select b.id from posts b join people p on p.id = b.author where author = :who",
      "beside_repeat.sql": "select id from posts where id = :post and (author = :user or author <> :user)",
      "pseudo.sql": "select t.n from tickets t where t.identitycol = :p",
      "pseudo_bare.sql": "select n from tickets where identitycol = :p",
      "bracketed.sql": "select t.n from tickets t where t.[identitycol] = :p",
      "bracketed_bare.sql": "select n from tickets where [identitycol] = :p",
      "own.sql": "select t.n from tickets t where t.n = :p",
      "guid_pseudo.sql": "select f.id from files f where f.rowguidcol = :p",
      "guid_bracketed.sql": "select f.id from files f where f.[rowguidcol] = :p",
      "with.sql": "with t as (select id from people) select id from t where id = :id",
    };
    const out = await declarations(root, queries);
    assert.deepEqual(types(out["joined.sql"]!), {
      params: `{ a: ${person}; b: ${person} }`,
      row: `{ person: ${person}; post: ${post} | null; author: ${person} | null }`,
    });
    assert.deepEqual(types(out["repeat.sql"]!), { params: `{ p: ${person} }`, row: `{ id: ${post}; author: ${person} | null; tag: number | null }` });
    assert.equal(types(out["mixed.sql"]!).params, "{ p: number }");
    assert.equal(types(out["negated.sql"]!).params, `{ a: ${person}; b: ${post}; c: ${post}; d: ${post} }`);
    for (const file of ["ordinary", "casts", "composite", "ambiguous"]) assert.doesNotMatch(out[file + ".sql"]!, /Id</, file);
    const quoted = 'Id<string, "dbo.[odd.name].key">';
    assert.deepEqual(types(out["quoted.sql"]!), { params: `{ key: ${quoted} }`, row: `{ key: ${quoted} }` });
    assert.equal(types(out["scalar.sql"]!).row, person);
    assert.deepEqual(types(out["now.sql"]!), { params: `{ id: ${person} }`, row: `{ person: ${person} }` });
    assert.deepEqual(types(out["past.sql"]!), { params: "{ id: number }", row: "{ person: number }" });
    assert.equal(types(out["assign.sql"]!).params, `{ id?: ${person} | null }`);
    assert.deepEqual(types(out["view.sql"]!), { params: "{ v: number }", row: `{ via: number; direct: ${person} }` });
    assert.equal(types(out["view_star.sql"]!).row, `{ id: number; direct: ${person} }`);
    assert.deepEqual(types(out["write.sql"]!), {
      params: `{ id: ${post}; author?: ${person} | null }`,
      row: `{ id: ${post}; author: ${person} | null }`,
    });
    assert.deepEqual(types(out["edit.sql"]!), {
      params: `{ person?: ${person} | null; id: ${post} }`,
      row: `{ prior: ${person} | null; current_author: ${person} | null }`,
    });
    assert.deepEqual(types(out["remove.sql"]!), { params: `{ id: ${post} }`, row: `{ id: ${post} }` });
    assert.deepEqual(types(out["edit_joined.sql"]!), { params: `{ person?: ${person} | null; id: ${post}; other: ${person} }`, row: `{ id: ${post}; reader: ${person} }` });
    assert.equal(types(out["remove_joined.sql"]!).params, `{ person: ${person}; id: ${post} }`);
    assert.deepEqual(types(out["cased.sql"]!), { params: `{ id: ${person} }`, row: `{ person: ${person} }` });
    assert.equal(types(out["bare_join.sql"]!).params, `{ who: ${person} }`);
    assert.equal(types(out["beside_repeat.sql"]!).params, `{ post: ${post}; user: ${person} }`);
    // Without brackets, `identitycol` is the IDENTITY column whatever it is called, not the column of that name.
    for (const file of ["pseudo", "pseudo_bare"]) assert.equal(types(out[file + ".sql"]!).params, "{ p: number }", file);
    for (const file of ["bracketed", "bracketed_bare"]) assert.equal(types(out[file + ".sql"]!).params, `{ p: ${person} }`, file);
    assert.equal(types(out["own.sql"]!).params, '{ p: Id<number, "dbo.tickets.n"> }');
    assert.equal(types(out["guid_pseudo.sql"]!).params, "{ p: string }");
    assert.equal(types(out["guid_bracketed.sql"]!).params, '{ p: Id<string, "dbo.owners.id"> }');
    for (const [name, p, found] of [["pseudo", 1, true], ["pseudo", 2, false], ["bracketed", 1, false], ["bracketed", 2, true]] as const) {
      const rows = [(await on(db.pool).run(await built(root, `${name}_${p}`, queries[`${name}.sql`]), { p })) ?? []].flat();
      assert.deepEqual(plain(rows), found ? [{ n: 1 }] : [], `${name} ${p}`);
    }
    assert.doesNotMatch(out["with.sql"]!, /Id</);
    const joined = await built(root, "joined", queries["joined.sql"]);
    assert.deepEqual(plain(await on(db.pool).run(joined, { a: 1, b: 2 })), [{ person: 1, post: 10, author: 1 }, { person: 2, post: null, author: null }]);
    const write = await built(root, "write", queries["write.sql"]);
    assert.deepEqual(plain(await on(db.pool).run(write, { id: 11, author: 2 })), { id: 11, author: 2 });
    writeFileSync(join(root, ".reylo.yaml"), "js:\n  brand_ids: false\n");
    const plainTypes = await declarations(root, { "joined.sql": queries["joined.sql"], "write.sql": queries["write.sql"], "scalar.sql": queries["scalar.sql"], "assign.sql": queries["assign.sql"] });
    assert.equal(types(plainTypes["scalar.sql"]!).row, "number");
    assert.equal(types(plainTypes["assign.sql"]!).params, "{ id?: number | null }");
    for (const text of Object.values(plainTypes)) assert.doesNotMatch(text, /~reylo:id|Id</);
  } finally {
    await db.drop();
  }
});

test("SQL Server: ID evidence follows the visible, trusted constraint and its actual target", { skip: sqlserverLive, timeout: 120_000 }, async () => {
  const db = await sqlserverDatabase("reylo_sqlserver_id_target", `
    create table a (id int primary key);
    create table b (id int primary key);
    create table children (ref int not null, alt int not null, constraint parent foreign key(ref) references a(id));`, {}, "Latin1_General_100_CS_AS");
  try {
    const root = project(db.url);
    const sql = "select ref from children where ref = :p";
    const reference = async (at: string, table?: string) => {
      const id = table ? `Id<number, "dbo.${table}.id">` : "number";
      const out = await declarations(at, { "ref.sql": sql });
      assert.deepEqual(types(out["ref.sql"]!), { params: `{ p: ${id} }`, row: `{ ref: ${id} }` });
    };
    await reference(root, "a");
    const password = "T-" + crypto.randomUUID() + "a1";
    const user = await db.login(password);
    await db.pool.request().batch(`grant select on dbo.children to [${user}]`);
    const restricted = new URL(db.url);
    restricted.username = user;
    restricted.password = password;
    await reference(project(restricted.href));
    // An account denied a catalog view the keys are read from keeps every other type.
    await db.pool.request().batch(`grant view definition to [${user}]`);
    await reference(project(restricted.href), "a");
    await db.pool.request().batch(`deny select on sys.foreign_keys to [${user}]`);
    await reference(project(restricted.href));
    await db.pool.request().batch("alter table children nocheck constraint parent");
    await reference(root);
    await db.pool.request().batch("alter table children check constraint parent");
    await reference(root);
    await db.pool.request().batch("alter table children with check check constraint parent");
    await reference(root, "a");
    await db.pool.request().batch("alter table children drop constraint parent; alter table children add constraint parent foreign key(alt) references a(id)");
    await reference(root);
    await db.pool.request().batch("alter table children drop constraint parent; alter table children add constraint parent foreign key(ref) references b(id)");
    await reference(root, "b");
    // The two names have the same text if the schema and the table are joined with a space.
    await db.pool.request().batch("create schema [dbo sales]");
    await db.pool.request().batch("create table dbo.[sales orders] (id int primary key); create table [dbo sales].orders (id int primary key)");
    for (const parent of ["dbo.[sales orders]", "[dbo sales].orders"]) {
      await db.pool.request().batch(`alter table children drop constraint parent; alter table children add constraint parent foreign key(ref) references ${parent}(id)`);
      const id = `Id<number, "${parent}.id">`;
      const out = await declarations(root, { "ref.sql": sql });
      assert.deepEqual(types(out["ref.sql"]!), { params: `{ p: ${id} }`, row: `{ ref: ${id} }` });
    }
    const other = await sqlserverDatabase("reylo_other_id_target", "create table b (id int primary key); insert b values(7)");
    try {
      const catalog = new URL(other.url).pathname.slice(1);
      const remote = `select id from [${catalog}].dbo.b where id = :id`;
      const out = await declarations(root, { "other.sql": remote });
      assert.deepEqual(types(out["other.sql"]!), { params: "{ id: number }", row: "{ id: number }" });
      assert.deepEqual((await db.pool.request().query(`select id from [${catalog}].dbo.b`)).recordset.map((r: { id: number }) => r.id), [7]);
    } finally {
      await other.drop();
    }
  } finally {
    await db.drop();
  }
});

test("SQL Server: an int, smallint or tinyint parameter takes a whole number or a bigint, which tedious binds as it is, and refuses what it would truncate", () => {
  const bound = { text: "", values: [], marks: undefined };
  for (const v of [3, -0, 3n]) assert.equal(mssqlWriteWhole(v, "id", bound), v);
  for (const v of [3.5, "3", "", true, Number.NaN]) assert.throws(() => mssqlWriteWhole(v, "id", bound), { name: "TypeError", message: /^Parameter "id" is a SQL Server integer, which takes a whole number; got / });
  for (const label of ["int", "smallint", "tinyint", "bigint"]) {
    const q = defineQuery({ dialect: "sqlserver", sql: "select 1 as a where 1 = @id", params: ["id"], inputs: { id: { type: { kind: "integer", bits: 32, label }, nullable: false } }, columns: [["a", "int"]] });
    const encode = (id: unknown) => q["~standard"].query.encode({ id } as never);
    // A bigint's own BigInt() refuses a fraction.
    if (label === "bigint") assert.deepEqual(encode(3.5), [3.5]);
    else assert.throws(() => encode(3.5), /takes a whole number; got 3\.5/);
  }
});

test("SQL Server: a fixed-width parameter that affects the result cannot switch to a variable-width declaration", async () => {
  const pool = { connect: assert.fail, request: () => ({ input: assert.fail, query: assert.fail, batch: assert.fail }) };
  for (const [label, value, target] of [["char", "abcd", "varchar"], ["nchar", "😀😀", "nvarchar"], ["binary", new Uint8Array(4), "varbinary"]] as const) {
    const type = { kind: label === "binary" ? "bytes" : "string", label, size: { exact: 3 } } as never;
    const q = defineQuery({ dialect: "sqlserver", sql: "select @x as x", params: ["x"], inputs: { x: { type, nullable: false, bindLength: 3 } }, columns: [["x", "text"]] });
    await assert.rejects(async () => on(pool).run(q, { x: value }), new RegExp(`${label}\\(3\\).*${target}\\(max\\)`));
  }
});

test("SQL Server: each parameter is bound as the server typed it, and comes back as written", { skip: sqlserverLive, timeout: 120_000 }, async () => {
  const db = await sqlserverDatabase("reylo_sqlserver_params", SCHEMA, { decimalAsString: true });
  try {
    const root = project(db.url);
    const insert = "insert into t (id, flag, big, amount, label, title, raw, uid, day, at, stamp, zoned) output inserted.id values (:id, :flag, :big, :amount, :label, :title, :raw, :uid, :day, :at, :stamp, :zoned)";
    const out = await declarations(root, { "insert.sql": insert });
    assert.equal(
      types(out["insert.sql"]!).params,
      '{ id: Id<number, "dbo.t.id">; flag: boolean; big?: number | bigint | string | null; amount?: string | null; label?: string | null; title?: string | null; raw?: Uint8Array | null; uid?: string | null; day?: string | null; at?: string | null; stamp?: string | null; zoned?: string | null }',
    );
    const q = await built(root, "insert", insert);
    const exact = await exactDriver(db);
    const values = {
      id: 3, flag: true, big: 9223372036854775807n, amount: "-99999999.9999", label: "x".repeat(20), title: "😀".repeat(20), raw: new Uint8Array([1, 2, 3]), uid: "00000000-0000-0000-0000-000000000001",
      day: "9999-12-31", at: "00:00:00.001", stamp: "2026-01-02T03:04:05.1234567", zoned: "2026-01-02T03:04:05.123-07:00",
    };
    assert.deepEqual(plain(await on(db.pool).run(q, values)), { id: 3 });
    const back = await built(root, "back", "select big, label, title, raw, uid, day, at, stamp from t where id = :id");
    assert.deepEqual(plain(await on(db.pool).run(back, { id: 3 })), { big: 9223372036854775807n, label: values.label, title: values.title, raw: { bytes: [1, 2, 3] }, uid: "00000000-0000-0000-0000-000000000001", day: "9999-12-31", at: "00:00:00.001", stamp: "2026-01-02T03:04:05.1234567" });
    // A time finer than its column is rounded into it by the server, where tedious would round the last moment of a day past its end.
    assert.deepEqual(plain(await on(db.pool).run(q, { ...values, id: 4, label: "midnight", at: "23:59:59.9999999" })), { id: 4 });
    const own = (await db.pool.request().query("select convert(char(12), cast(cast('23:59:59.9999999' as time(7)) as time(3)), 114) as at")).recordset[0].at;
    assert.equal(((await on(db.pool).run(back, { id: 4 })) as { at: string }).at, own);
    // A datetimeoffset keeps the offset it was given on any tedious, read here as numbers and text.
    const offset = await built(root, "offset", "select datepart(tz, zoned) as tz, cast(cast(zoned as datetime2(3)) as nvarchar(30)) as local from t where id = :id");
    assert.deepEqual(plain(await on(db.pool).run(offset, { id: 3 })), { tz: -420, local: "2026-01-02 03:04:05.123" });
    if (exact) {
      const decimals = await built(root, "decimals", "select amount, zoned from t where id = :id");
      assert.deepEqual(plain(await on(db.pool).run(decimals, { id: 3 })), { amount: "-99999999.9999", zoned: "2026-01-02T03:04:05.123-07:00" });
    }
    // A decimal a double holds is bound on any tedious; one it doesn't, only where tedious writes it exactly.
    // Both the decimal check and the statement need buffered rows, even on a streaming pool.
    db.pool.config.stream = true;
    db.pool.config.arrayRowMode = true;
    const wide = await built(root, "wide", "select cast(cast(:d as decimal(38, 10)) as nvarchar(50)) as d");
    assert.deepEqual(await on(db.pool).run(wide, { d: "12.5" }), { d: "12.5000000000" });
    if (exact) assert.deepEqual(await on(db.pool).run(wide, { d: "1234567890123456789.0123456789" }), { d: "1234567890123456789.0123456789" });
    else await assert.rejects(async () => on(db.pool).run(wide, { d: "1234567890123456789.0123456789" }), /Parameter "d" is a SQL Server decimal, which tedious would write as 1234567890123456800: Reylo binds its exact text, which tedious writes with the pool's options\.decimalAsString set to true\./);
    // A day, a time or an offset the calendar lacks is refused, as SQL Server refuses its text, rather than rolled onto another and stored.
    await assert.rejects(async () => on(db.pool).run(q, { ...values, id: 4, day: "2026-02-30" }), /Parameter "day" is a SQL Server date, and "2026-02-30" is not its text/);
    await assert.rejects(async () => on(db.pool).run(q, { ...values, id: 4, at: "24:00:00" }), /Parameter "at" is a SQL Server time, and "24:00:00" is not its text/);
    await assert.rejects(async () => on(db.pool).run(q, { ...values, id: 4, stamp: "2026-02-30T03:04:05" }), /Parameter "stamp" is a SQL Server datetime2, and "2026-02-30T03:04:05" is not its text/);
    await assert.rejects(async () => on(db.pool).run(q, { ...values, id: 4, zoned: "2026-02-30T03:04:05Z" }), /Parameter "zoned" is a SQL Server datetimeoffset, and "2026-02-30T03:04:05Z" is not its text/);
    await assert.rejects(async () => on(db.pool).run(q, { ...values, id: 4, zoned: "2026-01-02T03:04:05+05:60" }), /Parameter "zoned" is a SQL Server datetimeoffset/);
    // A time finer than its `::type` is cut to it, where SQL Server's CAST would round each of these up: a datetime to the 300th of a second it holds, and a smalldatetime to its minute.
    const late = "2026-10-20T23:59:59.9996";
    const cut = await built(root, "cut", "select convert(varchar(30), :a::datetime2(3), 126) as a, convert(varchar(30), :b::datetime, 126) as b, convert(varchar(30), :c::smalldatetime, 126) as c, convert(varchar(30), :d::time(0), 114) as d, convert(varchar(40), :e::datetimeoffset(3), 127) as e");
    assert.deepEqual(plain(await on(db.pool).run(cut, { a: late, b: late, c: late, d: "23:59:59.6", e: `${late}Z` })), { a: "2026-10-20T23:59:59.999", b: "2026-10-20T23:59:59.997", c: "2026-10-20T23:59:00", d: "23:59:59", e: "2026-10-20T23:59:59.999Z" });
    // Text and bytes past the length of their `::type`, which SQL Server's CAST cuts, and fewer bytes than a binary(n) has, which it adds to, are refused.
    const sizes = await built(root, "sizes", "select :wide::nvarchar(4) as wide, :code::varchar(4) as code, convert(varchar(20), :bin::binary(4), 1) as bin, convert(varchar(20), :blob::varbinary(4), 1) as blob");
    const fits = { wide: "ab😀", code: "abcd", bin: Uint8Array.of(0, 255, 1, 0), blob: Uint8Array.of(0, 255) };
    assert.deepEqual(plain(await on(db.pool).run(sizes, fits)), { wide: "ab😀", code: "abcd", bin: "0x00FF0100", blob: "0x00FF" });
    for (const past of [{ wide: "abc😀" }, { code: "abcd " }, { bin: new Uint8Array(5) }, { bin: new Uint8Array(3) }, { blob: new Uint8Array(5) }]) await assert.rejects(async () => on(db.pool).run(sizes, { ...fits, ...past }), /at most 4 (?:UTF-16 code units|bytes); got 5|binary\(4\), 4 bytes; got 3/, JSON.stringify(past));
    // One a datetime holds is itself, named by its nearest millisecond or by the digits a datetime2 keeps of it.
    const tick = await built(root, "tick", "select convert(varchar(30), :a::datetime, 126) as a, convert(varchar(30), :b::datetime, 126) as b, convert(varchar(30), :c::datetime, 126) as c, convert(varchar(30), :d::datetime, 126) as d");
    const day = "2026-10-20T10:00:00";
    assert.deepEqual(plain(await on(db.pool).run(tick, { a: `${day}.0066667`, b: `${day}.0033333`, c: `${day}.99666667`, d: `${day}.0066` })), { a: `${day}.007`, b: `${day}.003`, c: `${day}.997`, d: `${day}.003` });
    await assert.rejects(async () => on(db.pool).run(cut, { a: late, b: late, c: "2026-10-20T23:59:99.5", d: "23:59:59", e: `${late}Z` }), /Parameter "c" is a SQL Server (?:small)?datetime2?, and "2026-10-20T23:59:99\.5" is not its text/);
    const leap = await built(root, "leap", "select cast(:day as date) as day");
    assert.deepEqual(plain(await on(db.pool).run(leap, { day: "2024-02-29" })), { day: "2024-02-29" });
    // A text or binary value longer than its column is the server's to meet: no match, or error 2628 on a write
    // (a binary's trailing zeros are cut without one, as a text's trailing spaces are).
    const byLabel = await built(root, "by_label", "select id from t where label = :label");
    assert.deepEqual(plain(await on(db.pool).run(byLabel, { label: values.label })), [{ id: 3 }]);
    assert.deepEqual(await on(db.pool).run(byLabel, { label: values.label + "y" }), []);
    const byCode = await built(root, "by_code", "select id from t where code = :code");
    assert.deepEqual(await on(db.pool).run(byCode, { code: "abcd" }), []);
    await assert.rejects(async () => on(db.pool).run(q, { ...values, id: 5, label: values.label + "y" }), (e: any) => e.number === 2628);
    await assert.rejects(async () => on(db.pool).run(q, { ...values, id: 6, title: values.title + "😀" }), (e: any) => e.number === 2628);
    await assert.rejects(async () => on(db.pool).run(q, { ...values, id: 7, raw: new Uint8Array(9).fill(1) }), (e: any) => e.number === 2628);
    // A value tedious would truncate for an integer is refused: a fraction would match the row it is not, and "" the row 0.
    const byId = await built(root, "by_id", "select id from t where id = :id");
    assert.deepEqual(plain(await on(db.pool).run(byId, { id: 3 })), { id: 3 });
    await assert.rejects(async () => on(db.pool).run(byId, { id: 3.5 }), /Parameter "id" is a SQL Server integer, which takes a whole number; got 3\.5\./);
    await assert.rejects(async () => on(db.pool).run(byId, { id: "" as never }), /Parameter "id" is a SQL Server integer, which takes a whole number; got ""\./);
    const bySmall = await built(root, "by_small", "select id from t where small = :small");
    await assert.rejects(async () => on(db.pool).run(bySmall, { small: -1.5 }), /Parameter "small" is a SQL Server integer, which takes a whole number; got -1\.5\./);
    // A time's text that is none is refused before anything is sent.
    await assert.rejects(async () => on(db.pool).run(q, { ...values, id: 4, day: "tomorrow" }), /Parameter "day" is a SQL Server date, and "tomorrow" is not its text/);
  } finally {
    await db.drop();
  }
});

test("SQL Server: a time finer than the column it is compared with is compared as it is", { skip: sqlserverLive, timeout: 120_000 }, async () => {
  const db = await sqlserverDatabase("reylo_sqlserver_times", "create table times (at time(3) not null, stamp datetime2(3) not null, zoned datetimeoffset(3) not null, legacy datetime not null, minute smalldatetime not null)");
  try {
    const root = project(db.url);
    const held = { at: "12:00:00.123", stamp: "2026-01-02T12:00:00.123", zoned: "2026-01-02T12:00:00.123+02:00", legacy: "2026-01-02T12:00:00.123", minute: "2026-01-02T12:00:00" };
    const finer = { at: "12:00:00.1234", stamp: "2026-01-02T12:00:00.1234", zoned: "2026-01-02T12:00:00.1234+02:00", legacy: "2026-01-02T12:00:00.1234", minute: "2026-01-02T12:00:45" };
    const insert = await built(root, "insert", "insert into times (at, stamp, zoned, legacy, minute) values (:at, :stamp, :zoned, :legacy, :minute)");
    await on(db.pool).run(insert, held);
    // A datetime holds no .124 either, whose nearest is the .123 stored.
    for (const [column, value] of [...Object.entries(finer), ["legacy", "2026-01-02T12:00:00.124"]] as [keyof typeof finer, string][]) {
      const equal = await built(root, `equal_${column}`, `select count(*) as n from times where ${column} = :v`);
      const before = await built(root, `before_${column}`, `select count(*) as n from times where ${column} < :v`);
      const count = async (q: typeof equal, v: string) => ((await on(db.pool).run(q, { v })) as { n: number }).n;
      assert.deepEqual([await count(equal, held[column]), await count(before, held[column])], [1, 0], `${column}, the value it holds`);
      assert.deepEqual([await count(equal, value), await count(before, value)], [0, 1], `${column}, a finer one`);
    }
    // One it is written to rounds it by the server's own rule: a smalldatetime to the nearest minute.
    await on(db.pool).run(insert, { ...held, minute: "2026-01-02T12:00:45" });
    assert.deepEqual((await db.pool.request().query("select convert(char(16), minute, 120) as minute from times order by minute")).recordset.map((r: { minute: string }) => r.minute), ["2026-01-02 12:00", "2026-01-02 12:01"]);
  } finally {
    await db.drop();
  }
});

test("SQL Server: a finer time keeps its parameter's type where a wider one would change the result, or arithmetic would refuse it", { skip: sqlserverLive, timeout: 120_000 }, async () => {
  const db = await sqlserverDatabase("reylo_sqlserver_held_times", "create table times (id int not null, at time(3) not null, stamp datetime2(3) not null, legacy datetime not null, minute smalldatetime not null)");
  try {
    const root = project(db.url);
    await db.pool.request().batch("insert times values (1, '12:00:00.123', '2026-01-02T12:00:00.123', '2026-01-02T12:00:00.003', '2026-01-02T12:00:00')");
    const finer = { at: "13:00:00.1239", stamp: "2026-01-03T12:00:00.1239", legacy: "2026-01-03T23:59:59.999", minute: "2026-01-03T12:00:45" };
    // Each cut to its type, never rounded up, as a `datetime` of .999 would be to the next day.
    const cut = { at: "13:00:00.123", stamp: "2026-01-03T12:00:00.123", legacy: "2026-01-03T23:59:59.997", minute: "2026-01-03T12:00:00" };
    const held = { at: "12:00:00.123", stamp: "2026-01-02T12:00:00.123", legacy: "2026-01-02T12:00:00.003", minute: "2026-01-02T12:00:00" };
    for (const column of Object.keys(finer) as (keyof typeof finer)[]) {
      const either = await built(root, `either_${column}`, `select coalesce(${column}, :v) as v from times`);
      // The server gives a parameter beside a time(3) or a datetime2(3) 7 digits there, and so the result.
      assert.deepEqual(plain(await on(db.pool).run(either, { v: finer[column] })), [{ v: held[column] + (column === "at" || column === "stamp" ? "0000" : "") }], `${column}, in a coalesce`);
      const both = await built(root, `both_${column}`, `select ${column} as v, 0 as n from times union all select :v, 1 order by n`);
      assert.deepEqual(plain(await on(db.pool).run(both, { v: finer[column] })), [{ v: held[column], n: 0 }, { v: cut[column], n: 1 }], `${column}, in a union`);
      // A driver given the text alone would declare it as text, which the server rounds.
      assert.throws(() => both["~standard"].query.encode({ v: finer[column] }), /how a parameter of it is declared, depends on its input/);
      // A parameter alone in a comparison there is still compared as it is.
      const mixed = await built(root, `mixed_${column}`, `select coalesce(${column}, :v) as v from times where ${column} < :after`);
      assert.equal(((await on(db.pool).run(mixed, { v: finer[column], after: { at: "12:00:00.1239", stamp: "2026-01-02T12:00:00.1239", legacy: "2026-01-02T12:00:00.004", minute: "2026-01-02T12:00:45" }[column] })) as unknown[]).length, 1, `${column}, compared beside it`);
    }
    // A comparison with no space before the parameter, under a hint, and a variable's value are its own uses.
    const glued = await built(root, "glued", "select id from times where legacy<:v option (recompile)");
    assert.deepEqual(plain(await on(db.pool).run(glued, { v: "2026-01-02T12:00:00.004" })), [{ id: 1 }]);
    const set = await built(root, "set", "declare @d smalldatetime; set @d = :v; select convert(char(16), @d, 120) as at");
    assert.deepEqual(plain(await on(db.pool).run(set, { v: "2026-01-02T12:00:45" })), { at: "2026-01-02 12:01" });
    // However long its fraction, held to its type or compared.
    const long = await built(root, "long", "select 0 as n, legacy as v from times where stamp < :after union all select 1, :v order by n");
    assert.deepEqual(plain(await on(db.pool).run(long, { v: "2026-01-02T12:00:00.9999999999", after: "2026-01-02T12:00:00.1230000001" })), [{ n: 1, v: "2026-01-02T12:00:00.997" }]);
    for (const column of ["legacy", "minute"] as const) {
      const since = await built(root, `since_${column}`, `select id from times where ${column} > :v - 1`);
      assert.deepEqual(plain(await on(db.pool).run(since, { v: { legacy: "2026-01-03T12:00:00.001", minute: "2026-01-03T11:59:45" }[column] })), [{ id: 1 }], `${column}, in arithmetic`);
    }
    const once = await built(root, "once", "insert into times (id, at, stamp, legacy, minute) select 2, :at, :stamp, :legacy, :minute where not exists (select 1 from times where id = 2)");
    await on(db.pool).run(once, { at: held.at, stamp: held.stamp, legacy: held.legacy, minute: "2026-01-02T12:00:45" });
    assert.equal((await db.pool.request().query("select convert(char(16), minute, 120) as minute from times where id = 2")).recordset[0].minute, "2026-01-02 12:01");
  } finally {
    await db.drop();
  }
});

test("SQL Server: a finer time is compared as it is, and written by the column's own rounding, wherever the statement takes it from", { skip: sqlserverLive, timeout: 240_000 }, async () => {
  const db = await sqlserverDatabase("reylo_sqlserver_finer_times", "create table times (id int not null, at time(3) not null, stamp datetime2(3) not null, legacy datetime not null, minute smalldatetime not null)");
  try {
    const root = project(db.url);
    await db.pool.request().batch("insert times values (1, '12:00:00.123', '2026-01-02T12:00:00.123', '2026-01-02T12:00:00.003', '2026-01-02T12:00:00')");
    // Each a little after the row's, which it would be if it were cut.
    const after = { at: "12:00:00.1234", stamp: "2026-01-02T12:00:00.1234", legacy: "2026-01-02T12:00:00.0045", minute: "2026-01-02T12:00:45" };
    for (const [c, v] of Object.entries(after)) {
      const rows: Record<string, string> = {
        values: `select t.id from times t join (values (:v)) q(x) on t.${c} = q.x`,
        with: `with q as (select :v as x) select t.id from times t join q on t.${c} = q.x`,
        subquery: `select id from times where ${c} = (select :v)`,
        range: `select id from times where ${c} >= :v and ${c} < dateadd(hour, 1, :v)`,
        // The parser reads no `!<`, and of such a batch nothing says a datetime is free to keep its digits.
        ...(c === "legacy" ? { elapsed: "select t.id, datediff(day, q.x, t.legacy) as n from times t join (values (:v)) q(x) on t.legacy >= q.x" } : { not_less: `select id from times where ${c} !< :v` }),
        nullif: `select id from times where nullif(${c}, :v) is null`,
        case: `select id from times where case ${c} when :v then 1 else 0 end = 1`,
      };
      for (const [name, sql] of Object.entries(rows)) assert.deepEqual(plain((await on(db.pool).run(await built(root, `${name}_${c}`, sql), { v })) as object[]), [], `${c}, ${name}`);
    }
    // In every form of a write, and in an INTERSECT, which compares as = does.
    const writes = {
      top: "set nocount on delete top (1) from times output deleted.id where legacy = :v",
      named: "delete t output deleted.id from times t where t.legacy = :v",
      hinted: "merge times with (holdlock) as t using (select 1 as n) s on t.legacy = :v when matched then delete output deleted.id;",
      intersect: "select id from times where exists (select legacy intersect select :v)",
    };
    for (const [name, sql] of Object.entries(writes)) assert.deepEqual(plain((await on(db.pool).run(await built(root, `write_${name}`, sql), { v: after.legacy })) as object[]), [], name);
    // A range that starts just before the row still finds it.
    const range = await built(root, "range", "select id from times where legacy >= :v and legacy < dateadd(hour, 1, :v)");
    assert.deepEqual(plain((await on(db.pool).run(range, { v: "2026-01-02T12:00:00.0021" })) as object[]), [{ id: 1 }]);
    // Beside a column's own value in a CASE, a datetime keeps its type: a datetime2 of that value isn't the column's.
    const arms = { bare: ":v", shifted: "dateadd(day, 1, :v)", selected: "(select :v)", column: "q.x" };
    for (const [name, arm] of Object.entries(arms)) for (const [read, and] of [["", ""], ["un", " and t.id !< 1"]]) {
      const from = name === "column" ? "with q as (select :v as x) select t.id from times t cross join q" : "select t.id from times t";
      const either = await built(root, `either_${name}_${read}read`, `${from} where t.legacy = case when t.id = 0 then ${arm} else t.legacy end${and}`);
      assert.deepEqual(plain((await on(db.pool).run(either, { v: "2026-01-02T12:00:00.0045" })) as object[]), [{ id: 1 }], `${name}, ${read}read`);
    }
    const union = await built(root, "union_rows", "select t.id from times t join (select legacy from times union all select :v) q on t.legacy = q.legacy");
    assert.deepEqual(plain((await on(db.pool).run(union, { v: "2026-01-02T12:00:00.0111" })) as object[]), [{ id: 1 }]);
    const all = await built(root, "all", "insert into times (id, at, stamp, legacy, minute) select 2, '12:00', :stamp, '2026-01-01', :minute union all select 3, '12:00', :stamp, '2026-01-01', :minute");
    await on(db.pool).run(all, { stamp: "2026-01-02T12:00:00.0029999", minute: "2026-01-02T12:00:45" });
    const upsert = await built(root, "upsert", "merge times as t using (values (4, :stamp, :minute)) as s (id, stamp, minute) on t.id = s.id when matched then update set stamp = s.stamp when not matched then insert (id, at, stamp, legacy, minute) values (s.id, '12:00', s.stamp, '2026-01-01', s.minute);");
    await on(db.pool).run(upsert, { stamp: "2026-01-02T12:00:00.0029999", minute: "2026-01-02T12:00:45" });
    const stored = (await db.pool.request().query("select convert(varchar(30), stamp, 126) as stamp, convert(char(16), minute, 120) as minute from times where id > 1")).recordset;
    assert.deepEqual(stored.map((r: object) => ({ ...r })), Array.from({ length: 3 }, () => ({ stamp: "2026-01-02T12:00:00.003", minute: "2026-01-02 12:01" })));
  } finally {
    await db.drop();
  }
});

test("SQL Server: a longer parameter cannot change the result's type, even in a batch that writes", { skip: sqlserverLive, timeout: 120_000 }, async () => {
  const db = await sqlserverDatabase("reylo_sqlserver_lengths", SCHEMA);
  try {
    const root = project(db.url);
    const sql = "select datalength(:x + N'x') as bytes";
    const cast = "select datalength(cast(:x as nvarchar(max)) + N'x') as bytes";
    const out = await declarations(root, { "bounded.sql": sql, "wide.sql": cast });
    assert.equal(types(out["bounded.sql"]!).row, "{ bytes: number | null }");
    assert.equal(types(out["wide.sql"]!).row, "{ bytes: bigint | null }");
    const bounded = await built(root, "bounded", sql);
    const wide = await built(root, "wide", cast);
    const x = "😀".repeat(2000);
    assert.deepEqual(await on(db.pool).run(bounded, { x }), { bytes: 8000 });
    await assert.rejects(async () => on(db.pool).run(bounded, { x: x + "y" }), /Parameter "x".*nvarchar\(4000\).*nvarchar\(max\)/);
    assert.deepEqual(await on(db.pool).run(wide, { x: x + "y" }), { bytes: 8004n });
    const local = await built(root, "local", "declare @p_01 int = 1; " + sql + " where @p_01 = 1");
    await assert.rejects(async () => on(db.pool).run(local, { x: x + "y" }), /nvarchar\(4000\)/);
    const conditional = await built(root, "conditional", "if :x = N'a' select 1 as n else select 2 as n");
    assert.deepEqual(plain(await on(db.pool).run(conditional, { x: x + "y" })), [{ n: 2 }]);
    assert.throws(() => bounded["~standard"].query.encode({ x: "abc" }), /how a parameter of it is declared, depends on its input/);
    assert.deepEqual(wide["~standard"].query.encode({ x: x + "y" }), [x + "y"]);
    const stream = (async function* () { yield "x"; })();
    await assert.rejects(async () => on(db.pool).run(bounded, { x: stream }), /nvarchar of a known length, which takes a string/);
    const repeated = await built(root, "repeated", "select cast(:id as int) as id, cast(:x as nvarchar(4000)) as shown, datalength(:x + N'x') as bytes");
    await assert.rejects(async () => on(db.pool).run(repeated, { id: 1, x: x + "y" }), /nvarchar\(4000\)/);
    const write = await built(root, "write", "delete from t where id = 1; " + sql);
    await assert.rejects(async () => on(db.pool).run(write, { x: x + "y" }), /nvarchar\(4000\)/);
    assert.equal((await db.pool.request().query("select count(*) as n from t where id = 1")).recordset[0].n, 1);
    const text = await built(root, "text", "select datalength(:x + 'x') as bytes");
    assert.deepEqual(await on(db.pool).run(text, { x: "a".repeat(8000) }), { bytes: 8000 });
    await assert.rejects(async () => on(db.pool).run(text, { x: "a".repeat(8001) }), /varchar\(8000\).*varchar\(max\)/);
    const binary = await built(root, "binary", "select datalength(:x + 0x01) as bytes");
    assert.deepEqual(await on(db.pool).run(binary, { x: new Uint8Array(8000) }), { bytes: 8000 });
    await assert.rejects(async () => on(db.pool).run(binary, { x: new Uint8Array(8001) }), /varbinary\(8000\).*varbinary\(max\)/);
    const streamed = Object.assign(Buffer.from([1]), { async *[Symbol.asyncIterator]() { yield Buffer.from([2]); } });
    await assert.rejects(async () => on(db.pool).run(binary, { x: streamed }), /varbinary of a known length, which takes a Uint8Array/);
    const custom = Object.assign(Buffer.from([0, 1, 2]).subarray(1), { valueOf: () => stream });
    assert.deepEqual(await on(db.pool).run(binary, { x: custom }), { bytes: 3 });
    const lookup = await built(root, "lookup", "select id from t where title = :x");
    assert.deepEqual(await on(db.pool).run(lookup, { x: x + "y" }), []);
    const alias = await built(root, "alias", "select q.bytes from (select 'bytes' = datalength(:x + N'x')) q");
    await assert.rejects(async () => on(db.pool).run(alias, { x: x + "y" }), /nvarchar\(4000\)/);
    const pattern = " from t where title like N'%' + :term + N'%'";
    const search = await built(root, "search", "select id" + pattern);
    assert.deepEqual(search["~standard"].query.encode({ term: "llo" }), ["llo"]);
    assert.deepEqual(plain(await on(db.pool).run(search, { term: "llo" })), [{ id: 1 }]);
    const projected = await built(root, "projected", "select datalength(:term + N'x') as bytes" + pattern);
    assert.throws(() => projected["~standard"].query.encode({ term: "llo" }), /how a parameter of it is declared, depends on its input/);
    await assert.rejects(async () => on(db.pool).run(projected, { term: x + "y" }), /nvarchar\(4000\)/);
    // A variable OPENJSON path does not make either filter affect the result type.
    const start = "declare @path nvarchar(20) = N'$.items'; select ";
    const from = " from t cross apply openjson(N'{\"items\":[1]}', @path) j ";
    const filtered = await built(root, "filtered", start + "t.id" + from + "where t.title = :term and t.label = :label");
    const filters = { term: ROW_1.title, label: ROW_1.label };
    assert.deepEqual(filtered["~standard"].query.encode(filters), [filters.term, filters.label]);
    assert.deepEqual(plain(await on(db.pool).run(filtered, filters)), [{ id: 1 }]);
    // UNICODE returns int for either declaration, with or without a separate filter.
    const code = start + "unicode(:term + N'x') as code" + from;
    const stable = await built(root, "stable", code);
    assert.deepEqual(stable["~standard"].query.encode({ term: "a" }), ["a"]);
    const narrowed = await built(root, "narrowed", code + "where t.title = :title");
    assert.deepEqual(narrowed["~standard"].query.encode({ term: "a", title: ROW_1.title }), ["a", ROW_1.title]);
    assert.deepEqual(plain(await on(db.pool).run(narrowed, { term: "a".repeat(4001), title: ROW_1.title })), [{ code: 97 }]);
    const independent = await built(root, "independent", "select unicode(:term + N'x') as code, (select 1 as id for json path) as doc");
    assert.deepEqual(independent["~standard"].query.encode({ term: "a" }), ["a"]);
    // The outer JSON stays nvarchar(max) even when an inner int becomes bigint.
    const nested = await built(root, "nested", "select (select datalength(:term + N'x') as bytes for json path) as doc");
    assert.throws(() => nested["~standard"].query.encode({ term: "a" }), /how a parameter of it is declared, depends on its input/);
    // The parser reads no `!<`, so the server's describe alone tells these two apart (batch.rs holds it to that).
    const unparsed = await built(root, "unparsed", start + "t.id" + from + "where title = :term and 1 !< 0");
    assert.deepEqual(unparsed["~standard"].query.encode({ term: "llo" }), ["llo"]);
    const changing = await built(root, "changing", start + "datalength(:term + N'x') as bytes" + from + "where 1 !< 0");
    assert.throws(() => changing["~standard"].query.encode({ term: "llo" }), /how a parameter of it is declared, depends on its input/);
    const mixed = await built(root, "mixed", start + "datalength(:b + N'y') as bytes" + from + "where t.title = :a");
    await assert.rejects(async () => on(db.pool).run(mixed, { a: "a", b: x + "y" }), /Parameter "b".*nvarchar\(4000\)/);
  } finally {
    await db.drop();
  }
});

test("SQL Server: varchar parameters count bytes in the database's code page", { skip: sqlserverLive, timeout: 120_000 }, async () => {
  for (const [collation, letter, limit] of [["French_CI_AS", "é", 8000], ["Cyrillic_General_100_CI_AS", "Ж", 8000], ["Japanese_CI_AS", "あ", 4000], ["Latin1_General_100_CI_AS_SC_UTF8", "é", 4000]] as const) {
    const db = await sqlserverDatabase("reylo_sqlserver_bytes", undefined, {}, collation);
    try {
      const text = await built(project(db.url), "bytes", "select datalength(:x + 'x') as bytes");
      assert.deepEqual(await on(db.pool).run(text, { x: letter.repeat(limit) }), { bytes: 8000 });
      await assert.rejects(async () => on(db.pool).run(text, { x: letter.repeat(limit + 1) }), /varchar\(8000\).*varchar\(max\)/);
      if (collation === "Japanese_CI_AS") {
        await db.pool.request().query("create table log_entries (id int)");
        const write = await built(project(db.url), "write", "insert into log_entries values (1); select datalength(:x + 'x') as bytes");
        const controller = new AbortController();
        const pending = on(db.pool).run(write, { x: letter.repeat(3000) }, { signal: controller.signal });
        controller.abort();
        await assert.rejects(pending, (e) => e === controller.signal.reason);
        assert.equal((await db.pool.request().query("select count(*) as n from log_entries")).recordset[0].n, 0);
        // Each request of a pool that streams would stream too, the one that measures a text included.
        db.pool.config.stream = true;
        const pair = await built(project(db.url), "pair", "select datalength(:a + 'x') as a, datalength(:b + 'x') as b");
        assert.deepEqual(await on(db.pool).run(pair, { a: letter.repeat(3000), b: "ｱ".repeat(7999) }), { a: 6001, b: 8000 });
        assert.equal(db.pool.config.stream, true);
      }
    } finally {
      await db.drop();
    }
  }
});

test("SQL Server: the JSON for json and json_object build is typed as what they write, and .run() returns it parsed, a decimal as its digits", { skip: sqlserverLive, timeout: 120_000 }, async () => {
  const db = await sqlserverDatabase("reylo_sqlserver_json", SCHEMA, { decimalAsString: true });
  try {
    const root = project(db.url);
    const sql = "select t.id, (select u.id, u.label, u.flag, u.amount as [money.amount] from t u where u.id = t.id for json path) as rows, json_object('id': t.id, 'title': t.title) as o from t order by t.id";
    const out = await declarations(root, { "json.sql": sql });
    // A NULL leaves its key out of a for json object, and json_object writes it as null.
    const { row } = types(out["json.sql"]!);
    assert.match(row, /rows: \{ id: number; label\?: string; flag: boolean; money\?: \{ amount\?: string \} \}\[\] \| null/);
    assert.match(row, /o: \{ id: number; title: string \| null \}/);
    const q = await built(root, "json", sql);
    const rows = plain(await on(db.pool).run(q, {})) as { rows: { id: number; flag: boolean; label?: string }[]; o: unknown }[];
    assert.deepEqual(rows[0]!.rows, [{ id: 1, label: "hello", flag: true, money: { amount: "12345678.1234" } }]);
    assert.deepEqual([rows[1]!.rows[0]!.id, rows[1]!.rows[0]!.flag, "label" in rows[1]!.rows[0]!], [2, false, false]);
    assert.deepEqual(rows[0]!.o, { id: 1, title: "héllo 😀" });
    assert.deepEqual(rows[1]!.o, { id: 2, title: null });
    // ISNULL already preserves an embedded array on SQL Server 2022, without an aggregate.
    const wrapped = await built(root, "wrapped_prices", "select json_object('prices': isnull(json_array(price), '[]')) as doc from t order by id");
    assert.deepEqual(plain(await on(db.pool).run(wrapped)), [{ doc: { prices: ["922337203685477.5807"] } }, { doc: { prices: [] } }]);
    const wide = await built(root, "wrapped_ids", "select json_object('ids': isnull(json_array(big), '[]')) as doc from t order by id");
    assert.deepEqual(((plain(await on(db.pool).run(wide, {}))) as { doc: { ids: bigint[] } }[]).map(({ doc }) => doc.ids), (await db.pool.request().query("select cast(big as varchar(20)) as big from t order by id")).recordset.map(({ big }: { big: string | null }) => (big === null ? [] : [BigInt(big)])));
    // SQL Server 2025 adds JSON_OBJECTAGG and JSON_ARRAYAGG. As with FOR JSON, the server sends its digits as text.
    const version = await db.pool.request().query("select cast(serverproperty('ProductMajorVersion') as int) as major");
    if (version.recordset[0].major >= 17) {
      const maps = "select json_objectagg(id : amount) as amounts, json_objectagg(id : amount absent on null) as present from t";
      const mapped = await declarations(root, { "maps.sql": maps });
      assert.equal(types(mapped["maps.sql"]!).row, "{ amounts: { [key: string]: string | null } | null; present: { [key: string]: string } | null }");
      const read = await built(root, "maps", maps);
      assert.deepEqual(plain(await on(db.pool).run(read)), { amounts: { "1": "12345678.1234", "2": null }, present: { "1": "12345678.1234" } });
      const nested = await built(root, "nested", "select json_object('by_id':json_objectagg(id :amount)) as doc from t");
      assert.deepEqual(plain(await on(db.pool).run(nested)), { doc: { by_id: { "1": "12345678.1234", "2": null } } });
      const correlated = await built(root, "correlated", "select (select json_objectagg(u.id : u.amount) from t u where u.id = t.id) as amounts from t order by id");
      assert.deepEqual(plain(await on(db.pool).run(correlated)), [{ amounts: { "1": "12345678.1234" } }, { amounts: { "2": null } }]);
      const outer = await built(root, "outer_value", "select (select json_objectagg('cost':amount)) as costs from t where id = 1");
      assert.deepEqual(plain(await on(db.pool).run(outer)), { costs: { cost: "12345678.1234" } });
      const grouped = await built(root, "outer_group", "select a.id, (select json_objectagg('cost' : a.amount)) as costs from t a group by a.id order by a.id");
      assert.deepEqual(plain(await on(db.pool).run(grouped)), [{ id: 1, costs: { cost: "12345678.1234" } }, { id: 2, costs: { cost: null } }]);
      const inputs = await built(root, "inputs", "select (select json_objectagg(b.k : b.v) from (values (a.id, a.amount)) b(k, v)) as amounts from t a order by a.id");
      assert.deepEqual(plain(await on(db.pool).run(inputs)), [{ amounts: { "1": "12345678.1234" } }, { amounts: { "2": null } }]);
      const defaults = await built(root, "defaults", `select json_object(
        'all':(select (json_objectagg(id : amount)) from t),
        'wrapped':(select isnull(json_objectagg(id : amount), '{}') from t),
        'empty':isnull((select json_objectagg(id : amount) from t where id < 0), '{}'),
        'text':(select coalesce(json_objectagg(id : amount), '{}') from t)
      ) as doc`);
      const doc = (await on(db.pool).run(defaults)).doc;
      assert.deepEqual(plain(doc.all), { "1": "12345678.1234", "2": null });
      assert.deepEqual(plain(doc.wrapped), plain(doc.all));
      assert.deepEqual(plain(doc.empty), {});
      assert.equal(typeof doc.text, "string");
      const empty = await built(root, "empty", maps + " where id < 0");
      assert.deepEqual(plain(await on(db.pool).run(empty)), { amounts: null, present: null });
      const wide = await built(root, "wide", "select json_objectagg(id : big) as quantities from t");
      assert.equal((await on(db.pool).run(wide)).quantities["1"], 9007199254740993n);
      const arrays = "select json_arrayagg(price order by id) as prices, json_arrayagg(label order by id null on null) as labels from t";
      const groupedArrays = "select flag, json_arrayagg(json_object('id': id, 'price': price) order by id) as items from t group by flag order by flag";
      const declared = await declarations(root, { "arrays.sql": arrays, "grouped.sql": groupedArrays });
      assert.equal(types(declared["arrays.sql"]!).row, "{ prices: string[] | null; labels: (string | null)[] | null }");
      assert.match(types(declared["grouped.sql"]!).row, /items: \{ id: number; price: string \| null \}\[\]/);
      const list = await built(root, "arrays", arrays);
      assert.deepEqual(plain(await on(db.pool).run(list, {})), { prices: ["922337203685477.5807"], labels: ["hello", null] });
      const buckets = await built(root, "grouped", groupedArrays);
      assert.deepEqual(plain(await on(db.pool).run(buckets, {})), [
        { flag: false, items: [{ id: 2, price: null }] },
        { flag: true, items: [{ id: 1, price: "922337203685477.5807" }] },
      ]);
      const emptyArray = await built(root, "empty_array", "select json_arrayagg(price) as prices from t where id > :above::int");
      assert.deepEqual(plain(await on(db.pool).run(emptyArray, { above: 1 })), { prices: [] });
      assert.deepEqual(plain(await on(db.pool).run(emptyArray, { above: 2 })), { prices: null });
      const outerArrays = await built(root, "outer_arrays", "select a.id, (select json_arrayagg(a.price)) as prices from t a group by a.id order by a.id");
      assert.deepEqual(plain(await on(db.pool).run(outerArrays)), [{ id: 1, prices: ["922337203685477.5807"] }, { id: 2, prices: [] }]);
      const big = await built(root, "big", "select json_arrayagg(big order by id) as ids from t");
      assert.equal((await on(db.pool).run(big, {})).ids[0], 9007199254740993n);
      const arrayDefaults = await built(root, "array_defaults", `select json_arrayagg(isnull(json_array(price), '[]') order by id) as prices,
        json_arrayagg(coalesce(json_array(id), '[]') order by id) as strings from t`);
      assert.deepEqual(plain(await on(db.pool).run(arrayDefaults)), { prices: [["922337203685477.5807"], []], strings: ["[1]", "[2]"] });
      const mixed = await built(root, "mixed", `select g, json_objectagg(id : price) as prices, json_arrayagg(id order by id desc) as ids,
        json_object('n':count(*)) as summary from (select 1 as g, id, price from t) s group by g`);
      assert.deepEqual(plain(await on(db.pool).run(mixed)), [{ g: 1, prices: { "1": "922337203685477.5807", "2": null }, ids: [2, 1], summary: { n: 2 } }]);
      const scalar = await built(root, "scalar", `select json_object(
        'items':(select json_arrayagg(u.price) from t u where u.id < t.id),
        'empty':isnull((select json_arrayagg(price) from t where id < 0), '[]'),
        'text':(select coalesce(json_arrayagg(id order by id), '[]') from t)
      ) as doc from t order by id`);
      assert.deepEqual(plain(await on(db.pool).run(scalar)), [
        { doc: { items: null, empty: [], text: "[1,2]" } },
        { doc: { items: ["922337203685477.5807"], empty: [], text: "[1,2]" } },
      ]);
    }
  } finally {
    await db.drop();
  }
});

test("SQL Server: a batch is typed by its result statement, with its own variables, and an exec by its procedure's first result set", { skip: sqlserverLive, timeout: 120_000 }, async () => {
  const db = await sqlserverDatabase("reylo_sqlserver_batches", `${SCHEMA}\nGO\ncreate procedure dbo.flags @min int as select id, flag from t where id >= @min order by id;\nGO\ncreate procedure dbo.by_title @title nvarchar(40) as select id from t where title = @title;`, { decimalAsString: true });
  try {
    const root = project(db.url);
    const batch = "declare @from int = @start + 1, @to int = 100\ndeclare @seen table (id int not null)\ninsert into @seen (id) select id from t where id >= @from\nselect id, flag from t where id = @from and id in (select id from @seen) and id < @to";
    const branch = "if @wanted = 1 select id, label from t where id = 1";
    const out = await declarations(root, { "batch.sql": batch, "branch.sql": branch, "proc.sql": "exec dbo.flags @min = @min" });
    // @start is a parameter; @from, @to and @seen are the batch's own. The lookup by key returns at most one row.
    assert.deepEqual(types(out["batch.sql"]!), { params: "{ start: number }", row: "{ id: number; flag: boolean }" });
    assert.match(out["batch.sql"]!, /"maybeOne"/);
    // A branch's row may not come, so one row is at most one.
    assert.match(out["branch.sql"]!, /"maybeOne"/);
    assert.match(out["proc.sql"]!, /"many"/);
    const b = await built(root, "batch", batch);
    assert.deepEqual(plain(await on(db.pool).run(b, { start: 0 })), { id: 1, flag: true });
    const byTitle = await built(root, "byTitle", "exec dbo.by_title :title");
    assert.deepEqual(byTitle["~standard"].query.encode({ title: "hello" }), ["hello"]);
    const e = await built(root, "proc", "exec dbo.flags @min = @min");
    assert.deepEqual(plain(await on(db.pool).run(e, { min: 2 })), [{ id: 2, flag: false }]);
  } finally {
    await db.drop();
  }
});

test("SQL Server: a join whose every table a unique key holds returns its one row or null, and any other join its rows", { skip: sqlserverLive, timeout: 120_000 }, async () => {
  const schema = `create table account (id int not null primary key, parent int null, name nvarchar(20) not null);
insert into account values (1, null, N'root'), (2, 1, N'child'), (3, 1, N'sibling'), (16777216, 1, N'a'), (16777217, 1, N'b');
create table ord (id int not null primary key, acct int null, wide bigint null, ratio real null);
insert into ord values (1, 2, 2, 16777216), (2, null, null, null);`;
  const db = await sqlserverDatabase("reylo_sqlserver_joined_keys", schema);
  try {
    const root = project(db.url);
    const files = {
      "account.sql": "select o.id, a.name from ord o join account a on a.id = o.acct where o.id = :id",
      "parent.sql": "select o.id, a.name, p.name as parent from ord o left join account a on a.id = o.acct left join account p on p.id = a.parent where o.id = :id",
      "wide.sql": "select a.name from account a join ord o on o.wide = a.id where o.id = :id",
      "siblings.sql": "select s.name from ord o join account a on a.id = o.acct join account s on s.parent = a.parent where o.id = :id",
      "ratio.sql": "select a.name from ord o join account a on a.id = o.ratio where o.id = :id order by a.id",
    };
    const out = await declarations(root, files);
    for (const name of ["account.sql", "parent.sql", "wide.sql"]) assert.match(out[name]!, /"maybeOne"/, name);
    // Another account with the same parent, and an int key compared as a real, can be many rows.
    for (const name of ["siblings.sql", "ratio.sql"]) assert.match(out[name]!, /"many"/, name);
    const account = await built(root, "account", files["account.sql"]);
    assert.deepEqual(plain(await on(db.pool).run(account, { id: 1 })), { id: 1, name: "child" });
    assert.equal(await on(db.pool).run(account, { id: 2 }), null);
    const parent = await built(root, "parent", files["parent.sql"]);
    assert.deepEqual(plain(await on(db.pool).run(parent, { id: 1 })), { id: 1, name: "child", parent: "root" });
    assert.deepEqual(plain(await on(db.pool).run(parent, { id: 2 })), { id: 2, name: null, parent: null });
    assert.deepEqual(plain(await on(db.pool).run(await built(root, "wide", files["wide.sql"]), { id: 1 })), { name: "child" });
    assert.deepEqual(plain(await on(db.pool).run(await built(root, "ratio", files["ratio.sql"]), { id: 1 })), [{ name: "a" }, { name: "b" }]);
  } finally {
    await db.drop();
  }
});

test("SQL Server: a key's name is matched in any case where the database ignores case, and as written where it doesn't", { skip: sqlserverLive, timeout: 120_000 }, async () => {
  // A Turkish collation pairs i with İ and I with ı, so `id` names İD there, and not the key.
  const schema = `create table People (Id int not null primary key, Boss int null);
insert into People values (1, null), (2, 1);
create table Tr (ID int not null primary key, İD int not null);
insert into Tr values (1, 7), (2, 7);`;
  for (const [collation, files] of [
    ["SQL_Latin1_General_CP1_CI_AS", { lookup: ["select id from people where ID = :id", "maybeOne"], join: ["select p.id, B.Id as boss from people P left join People b on B.id = p.BOSS where P.id = :id", "maybeOne"] }],
    ["Turkish_100_CI_AS", { lookup: ["select ID from Tr where id = :id", "many"], exact: ["select ID from Tr where ID = :id", "maybeOne"] }],
    ["Latin1_General_100_CS_AS", { exact: ["select Id from People where Id = :id", "maybeOne"] }],
  ] as [string, Record<string, [string, string]>][]) {
    const db = await sqlserverDatabase("reylo_sqlserver_names", schema, {}, collation);
    try {
      const out = await declarations(project(db.url), Object.fromEntries(Object.entries(files).map(([name, [sql]]) => [`${name}.sql`, sql])));
      for (const [name, [, returns]] of Object.entries(files)) assert.match(out[`${name}.sql`]!, new RegExp(`"${returns}"`), `${collation}: ${name}`);
      if (collation.startsWith("Turkish")) assert.equal((await db.pool.request().query("select ID from Tr where id = 7")).recordset.length, 2);
    } finally {
      await db.drop();
    }
  }
});

test("SQL Server: a key bounds no read of a table's past, where two transactions can leave it two rows at one instant", { skip: sqlserverLive, timeout: 120_000 }, async () => {
  const db = await sqlserverDatabase(
    "reylo_sqlserver_past",
    `create table member (id int not null primary key, role varchar(20) not null, s datetime2 generated always as row start not null, e datetime2 generated always as row end not null, period for system_time (s, e)) with (system_versioning = on (history_table = dbo.member_history));
insert into member (id, role) values (1, 'user');
create table badge (id int not null primary key, member_id int not null);
insert into badge values (7, 1);`,
  );
  try {
    // One transaction begins, another deletes the row, and the first writes it anew: its new row
    // counts from when the first began, before the old one ended.
    const pause = () => db.pool.request().query("waitfor delay '00:00:00.050'");
    await pause();
    const first = new db.mssql.Transaction(db.pool);
    await first.begin();
    await first.request().query("select count(*) as n from badge");
    await pause();
    const at = (await db.pool.request().query("select convert(varchar(40), sysutcdatetime(), 126) as at")).recordset[0].at;
    await pause();
    await db.pool.request().query("delete from member where id = 1");
    await first.request().query("insert into member (id, role) values (1, 'admin')");
    await first.commit();

    const root = project(db.url);
    const past = `member for system_time as of '${at}'`;
    const files = {
      "past.sql": `select id, role from ${past} where id = :id order by role`,
      "past_join.sql": `select b.id, m.role from badge b join ${past} m on m.id = b.member_id where b.id = :id order by m.role`,
      "past_first.sql": `select top 1 id, role from ${past} where id = :id order by role`,
      "present.sql": "select b.id, m.role from badge b join member m on m.id = b.member_id where b.id = :id",
    };
    const out = await declarations(root, files);
    for (const name of ["past.sql", "past_join.sql"]) assert.match(out[name]!, /"many"/, name);
    for (const name of ["past_first.sql", "present.sql"]) assert.match(out[name]!, /"maybeOne"/, name);
    const run = async (name: keyof typeof files, id: number) => plain(await on(db.pool).run(await built(root, name.slice(0, -4), files[name]), { id }));
    assert.deepEqual(await run("past.sql", 1), [{ id: 1, role: "admin" }, { id: 1, role: "user" }]);
    assert.deepEqual(await run("past_join.sql", 7), [{ id: 7, role: "admin" }, { id: 7, role: "user" }]);
    assert.deepEqual(await run("past_first.sql", 1), { id: 1, role: "admin" });
    assert.deepEqual(await run("present.sql", 7), { id: 7, role: "admin" });
  } finally {
    await db.drop();
  }
});

test("SQL Server: a parameter cast to nullable(…) and read into a variable takes null, which an optional filter reads as no filter", { skip: sqlserverLive, timeout: 120_000 }, async () => {
  const db = await sqlserverDatabase("reylo_sqlserver_optional", "create table users (id int not null primary key, email nvarchar(255) null);\ninsert into users values (1, N'ada@example.com'), (2, N'grace@example.com'), (3, null);");
  try {
    const root = project(db.url);
    const filter = "declare @e nvarchar(255) = @email::nullable(nvarchar(255));\nselect id from users where @e is null or email = @e order by id";
    // A null test of the variable alone makes the parameter take no null, as on every database.
    const bare = "declare @e nvarchar(255) = @email;\nselect id from users where @e is null or email = @e order by id";
    const out = await declarations(root, { "filter.sql": filter, "bare.sql": bare });
    assert.equal(types(out["filter.sql"]!).params, "{ email?: string | null }");
    assert.equal(types(out["bare.sql"]!).params, "{ email: string }");
    const q = await built(root, "filter", filter);
    assert.deepEqual(plain(await on(db.pool).run(q, { email: "ada@example.com" })), [{ id: 1 }]);
    assert.deepEqual(plain(await on(db.pool).run(q, { email: null })), [{ id: 1 }, { id: 2 }, { id: 3 }]);
    assert.deepEqual(plain(await on(db.pool).run(q, {})), [{ id: 1 }, { id: 2 }, { id: 3 }]);
    const b = await built(root, "bare", bare);
    assert.deepEqual(b["~standard"].query.encode({ email: "ada@example.com" }), ["ada@example.com"]);
    await assert.rejects(async () => on(db.pool).run(b, { email: null }), /Parameter "email" is null/);
  } finally {
    await db.drop();
  }
});

test("SQL Server: a statement the server refuses is a diagnostic at its place, and .try() reads a failed run as a QueryError with its number and constraint", { skip: sqlserverLive, timeout: 120_000 }, async () => {
  const db = await sqlserverDatabase("reylo_sqlserver_errors", SCHEMA, { decimalAsString: true });
  try {
    const root = project(db.url);
    const out = await transform(root, { "missing.sql": "select nope from t", "two.sql": "select 1 as a select 2 as b", "go.sql": "select 1 as a\nGO\nselect 2 as b", "temp.sql": "create table #x (id int); insert #x values (1); select id from #x" });
    assert.match(out["missing.sql"]!.diagnostics[0]!.messageText, /Invalid column name 'nope'/);
    assert.match(out["two.sql"]!.diagnostics[0]!.messageText, /Reylo types a batch's first result set, and a typed \.sql file returns one/);
    assert.match(out["go.sql"]!.diagnostics[0]!.messageText, /leave it out/);
    assert.match(out["temp.sql"]!.diagnostics[0]!.messageText, /use a table variable/);
    const json = await transform(root, { "json.sql": "select * from openjson(@doc)", "path.sql": "declare @path nvarchar(20) = N'$.items'; select value from openjson(@doc, @path)" });
    assert.equal(json["path.sql"]!.diagnostics[0]!.messageText, json["json.sql"]!.diagnostics[0]!.messageText);
    assert.equal(json["json.sql"]!.diagnostics[0]!.messageText, "SQL Server cannot tell the type of @doc in openjson: cast it to nvarchar(max), as in openjson(cast(@doc as nvarchar(max))).");
    const items = await built(root, "items", "select value from openjson(cast(@doc as nvarchar(max)))");
    assert.deepEqual(plain(await on(db.pool).run(items, { doc: "[1]" })), [{ value: "1" }]);
    const insert = await built(root, "dupe", "insert into t (id, flag) values (:id, 0)");
    await assert.rejects(async () => on(db.pool).run(insert, { id: 1 }), (e: any) => e.name === "RequestError" && e.number === 2627);
    const { error } = await on(db.pool).try(insert, { id: 1 });
    assert.equal(error?.name, "QueryError");
    assert.equal(error.number, 2627);
    assert.equal(error.table, "dbo.t");
    assert.match(error.constraint, /^PK__t__/);
    assert.match(error.message, /^Violation of PRIMARY KEY constraint 'PK__t__\w+'\. Cannot insert duplicate key in object 'dbo\.t'\. The duplicate key value is \(1\)\.$/);
  } finally {
    await db.drop();
  }
});

test("SQL Server: an ADO.NET connection string, and a named instance whose port SQL Server Browser gives, type a statement as the URL does", { skip: sqlserverLive, timeout: 120_000 }, async () => {
  const db = await sqlserverDatabase("reylo_sqlserver_connections", "create table t (id int primary key, name nvarchar(10) not null, nick nvarchar(10))");
  // A login whose password a connection string must quote, as it holds a `;` and a `'`.
  const password = "Semi;colon'q-1A";
  const url = new URL(db.url);
  const port = Number(url.port || 1433);
  // A relay on this machine to the test server, wherever that runs, and a stand-in SQL Server Browser
  // on this machine's UDP 1434, which gives every instance the relay's port.
  const relayedSockets = new Set<Socket>();
  const relay = createServer((client) => {
    const server = connect(port, url.hostname);
    relayedSockets.add(client).add(server);
    client.on("error", () => server.destroy());
    server.on("error", () => client.destroy());
    client.pipe(server).pipe(client);
  });
  const browser = createSocket("udp4");
  try {
    const login = await db.login(password);
    await db.pool.request().batch(`alter role db_owner add member [${login}]`);
    await new Promise<void>((done, fail) => {
      relay.once("error", fail);
      relay.listen(0, "127.0.0.1", () => done());
    });
    const relayed = (relay.address() as AddressInfo).port;
    await new Promise<void>((done, fail) => {
      browser.once("error", fail);
      browser.bind(1434, "127.0.0.1", () => done());
    });
    browser.on("message", (ask, from) => {
      const text = `ServerName;TEST;InstanceName;${ask.subarray(1).toString("latin1").replace(/\0+$/, "")};IsClustered;No;Version;16.0;tcp;${relayed};;`;
      const head = Buffer.from([0x05, 0, 0]);
      head.writeUInt16LE(text.length, 1);
      browser.send(Buffer.concat([head, Buffer.from(text, "latin1")]), from.port, from.address);
    });
    const database = url.pathname.slice(1);
    const tls = `Encrypt=${url.searchParams.get("encrypt") !== "false"};TrustServerCertificate=${url.searchParams.get("trustServerCertificate") === "true"}`;
    const signIn = `User ID=${login};Password="${password}"`;
    const connections = {
      "the URL": db.url,
      "a connection string": `Server=tcp:${url.hostname},${port};Initial Catalog=${database};${signIn};${tls}`,
      "a connection string naming an instance": `Data Source=127.0.0.1\\SQLEXPRESS;Database=${database};${signIn};${tls};Application Name=reylo-test`,
      "a URL naming an instance": `sqlserver://${login}:${encodeURIComponent(password)}@127.0.0.1/SQLEXPRESS/${database}${url.search}`,
      // Encryption of the login alone checks no certificate, as SqlClient's does: the test server's is self-signed.
      "a connection string encrypting the login alone": `Server=${url.hostname},${port};Database=${database};${signIn};Encrypt=False`,
    };
    for (const [label, connection] of Object.entries(connections)) {
      const out = await declarations(project(connection), { "row.sql": "select id, name, nick from t where id = :id" });
      assert.deepEqual(types(out["row.sql"]!), { params: '{ id: Id<number, "dbo.t.id"> }', row: '{ id: Id<number, "dbo.t.id">; name: string; nick: string | null }' }, label);
    }
    // A keyword that changes where the connection goes, which Reylo can't honor, is refused by name.
    const out = await transform(project(`${connections["a connection string"]};Failover Partner=elsewhere`), { "row.sql": "select 1 as a" });
    assert.match(out["row.sql"]!.diagnostics[0]!.messageText, /Failover Partner=elsewhere is not a setting Reylo can connect with/);
    assert.doesNotMatch(out["row.sql"]!.diagnostics[0]!.messageText, /colon/);
  } finally {
    try {
      browser.close();
    } catch {}
    relay.close();
    for (const socket of relayedSockets) socket.destroy();
    await db.drop();
  }
});

test("SQL Server: a driver that writes a varchar as each character's low byte is refused the ones it would store as others, and nothing is sent", async () => {
  const { mssql } = await import("../src/drivers-sqlserver.ts");
  const { MODULE } = await import("../src/query-internals.ts");
  const types = { VarChar: (n: number) => ["varchar", n], NVarChar: (n: number) => ["nvarchar", n], Text: () => ["text"] } as never;
  const sent: unknown[] = [];
  const pool = { connect() {}, request: () => ({ input: (_: string, ...rest: unknown[]) => void sent.push(rest.at(-1)), query: async () => ({ recordsets: [], columns: [] }) }) };
  // The page of a column's text: one byte a character, one the engine can't name, and UTF-8.
  const text = (label: string, encoding?: string) => ({ kind: "string", label, size: { max: 20 }, ...(encoding && { encoding }) });
  const run = async (lowBytes: boolean, type: object, value: string) => {
    sent.length = 0;
    const q = defineQuery({ dialect: "sqlserver", sql: "insert into t values (@x)", params: ["x"], inputs: { x: { type, nullable: false } }, columns: [] } as never);
    await mssql(types, lowBytes).run!(pool as never, (q as any)[MODULE], { text: "insert into t values (@p_1)", values: [value], marks: undefined });
    return sent;
  };
  for (const [encoding, value] of [["windows-1252", "\u20ac"], ["windows-1251", "\u0416"], ["IBM850", "caf\u00e9"], ["windows-1257", "\u00c6"], [undefined, "\u3042"], [undefined, "\u00e9"], ["utf-8", "\u00e9"]] as const) {
    await assert.rejects(run(true, text("varchar", encoding), value), /mssql before version 8 writes as another/, `${value} in ${encoding}`);
    assert.deepEqual(sent, []);
    assert.deepEqual(await run(false, text("varchar", encoding), value), [value]);
  }
  for (const [type, value] of [[text("varchar", "windows-1252"), "\u00e9\u00e0"], [text("varchar", "windows-1250"), "caf\u00e9"], [text("varchar", "windows-1257"), "caf\u00e9"], [text("text", "windows-1254"), "caf\u00e9"], [text("varchar", "IBM850"), "cafe"], [text("varchar", "utf-8"), "cafe"], [text("nvarchar"), "\u3042"]] as const) assert.deepEqual(await run(true, type, value), [value]);
});

test("SQL Server: text a varchar can't hold is refused before the statement is sent, by what the database says it holds, asked once a pool", async () => {
  const { mssql } = await import("../src/drivers-sqlserver.ts");
  const { MODULE } = await import("../src/query-internals.ts");
  const types = { VarChar: (n: number) => ["varchar", n], NVarChar: (n: number) => ["nvarchar", n], Text: () => ["text"] } as never;
  const run = async (label: string, held: string | null, ...values: unknown[]) => {
    const asked: string[] = [], sent: unknown[] = [];
    const pool = { connect() {}, request: () => ({ input: (_: string, ...rest: unknown[]) => void sent.push(rest.at(-1)), query: async (text: string) => (asked.push(text.includes("CodePage") ? "page" : "statement"), { recordset: text.includes("CodePage") ? [[held && Buffer.from(held, "utf16le")]] : [], recordsets: [], columns: [] }) }) };
    const q = defineQuery({ dialect: "sqlserver", sql: "insert into t values (@x)", params: ["x"], inputs: { x: { type: { kind: "string", label, size: { max: 20 }, encoding: "windows-1252" }, nullable: false } }, columns: [] } as never);
    const outcomes: string[] = [];
    for (const value of values) outcomes.push(await mssql(types, false).run!(pool as never, (q as any)[MODULE], { text: "insert into t values (@p_1)", values: [value], marks: undefined }).then(() => "sent", (e: Error) => e.message));
    return { asked, sent, outcomes };
  };
  const refusal = (label: string, character: string) => `Parameter "x" is text for a SQL Server ${label} with the character ${character}, which the database's code page doesn't have, so mssql would send a ? in its place: keep such text in an nvarchar column, or for a _UTF8 column cast the parameter: cast(… as nvarchar(max)).`;
  // ASCII is on every page, so nothing is asked.
  assert.deepEqual(await run("varchar", "é", "ada", "Why?"), { asked: ["statement", "statement"], sent: ["ada", "Why?"], outcomes: ["sent", "sent"] });
  for (const label of ["char", "varchar", "text"]) {
    assert.deepEqual(await run(label, "é", "é", "日", "e\u0301", "é😀", "é"), { asked: ["page", "statement", "statement"], sent: ["é", "é"], outcomes: ["sent", refusal(label, "日 (U+65E5)"), refusal(label, "\u0301 (U+0301)"), refusal(label, "😀 (U+1F600)"), "sent"] });
  }
  // An object goes as its text, and a database in UTF-8 lacks only half of a pair.
  let read = 0;
  assert.deepEqual((await run("varchar", "é", new String("日"), { valueOf: () => (read++ ? "日" : "ada") }, (async function* () { yield "日"; })())).outcomes, [refusal("varchar", "日 (U+65E5)"), "sent", 'Parameter "x" is text for a SQL Server varchar, which takes a string, not a stream.']);
  assert.equal(read, 1);
  assert.deepEqual((await run("varchar", null, "日😀", "a\ud83d")).outcomes, ["sent", refusal("varchar", "\ud83d (U+D83D)")]);
  assert.deepEqual((await run("nvarchar", "é", "日")).asked, ["statement"]);
});

test("SQL Server: a transaction that holds the pool's one connection asks what the database holds itself", { skip: sqlserverLive, timeout: 60_000 }, async () => {
  const db = await sqlserverDatabase("reylo_sqlserver_one", "create table cities (id int not null primary key, name varchar(40) not null);");
  const pool = await new db.mssql.ConnectionPool({ ...db.pool.config, pool: { max: 1 } }).connect();
  try {
    const root = project(db.url);
    const add = await built(root, "add", "insert into cities (id, name) values (@id, @name)");
    const transaction = new db.mssql.Transaction(pool);
    await transaction.begin();
    const waiting = on(pool).run(add, { id: 1, name: "Orléans" });
    waiting.catch(() => {});
    try {
      await on(transaction).run(add, { id: 2, name: "Nîmes" });
      await transaction.commit();
    } catch (error) {
      // The pool closes once its connection is back.
      await transaction.rollback();
      throw error;
    }
    await waiting;
    assert.equal((await pool.request().query("select count(*) as n from cities")).recordset[0].n, 2);
  } finally {
    await pool.close();
    await db.drop();
  }
});

test("SQL Server: a varchar parameter takes every character mssql writes in the database's code page, and refuses others", { skip: sqlserverLive, timeout: 120_000 }, async () => {
  // tedious's own encoder: a character its page holds reads back as itself.
  const iconv = createRequire(createRequire(realpathSync(join(DRIVERS, "mssql", "package.json"))).resolve("tedious"))("iconv-lite") as { encode(text: string, page: string): Uint8Array; decode(bytes: Uint8Array, page: string): string };
  const schema = "create table cities (id int not null primary key, name varchar(40) null, anywhere varchar(40) collate Latin1_General_100_CI_AS_SC_UTF8 null);";
  for (const [collation, page, lacks] of [["SQL_Latin1_General_CP1_CI_AS", "CP1252", "日本"], ["SQL_Latin1_General_CP850_CI_AS", "CP850", "日本"], ["Japanese_CI_AS", "CP932", "😀"], ["Chinese_Taiwan_Stroke_CI_AS", "CP950", "é"]] as const) {
    const db = await sqlserverDatabase("reylo_sqlserver_page", schema, {}, collation);
    try {
      const root = project(db.url);
      const echo = await built(root, "echo", "select cast(@text as varchar(max)) as text");
      let held = "";
      for (let c = 0xa0; c < 0x10000; c++) {
        const text = String.fromCharCode(c);
        if ((c < 0xd800 || c >= 0xf900) && c !== 0xfffd && iconv.decode(iconv.encode(text, page), page) === text) held += text;
      }
      assert.ok(held.length > 90, `${collation} holds ${held.length} characters`);
      assert.deepEqual(await on(db.pool).run(echo, { text: held }), { text: held });
      const refused = new RegExp(`with the character ${lacks === "日本" ? "日" : lacks} `);
      await assert.rejects(async () => on(db.pool).run(echo, { text: lacks }), refused);
      const add = await built(root, "add", "insert into cities (id, name) values (@id, @name)");
      await assert.rejects(async () => on(db.pool).run(add, { id: 1, name: lacks }), refused);
      assert.equal((await db.pool.request().query("select count(*) as n from cities")).recordset[0].n, 0);
      // Cast as the message says, the text goes whole to a column that holds it, and is found there.
      await on(db.pool).run(await built(root, "whole", "insert into cities (id, anywhere) values (@id, cast(@name as nvarchar(max)))"), { id: 1, name: lacks });
      assert.equal((await db.pool.request().query("select anywhere from cities")).recordset[0].anywhere, lacks);
      assert.deepEqual(await on(db.pool).run(await built(root, "found", "select id from cities where anywhere = cast(@name as nvarchar(max))"), { name: lacks }), [{ id: 1 }]);
    } finally {
      await db.drop();
    }
  }
});

test("SQL Server: a text cast on a code page of two bytes is held to its length in the page's bytes", { skip: sqlserverLive, timeout: 120_000 }, async () => {
  // Each character the page gives back as itself, and its bytes, by the server's word: none of a surrogate or a private one.
  const lengths = `with d as (select v from (values (0), (1), (2), (3), (4), (5), (6), (7), (8), (9), (10), (11), (12), (13), (14), (15)) d (v)), n as (select a.v * 4096 + b.v * 256 + c.v * 16 + d.v as n from d a, d b, d c, d d)
    select n, datalength(convert(varchar(4), nchar(n) collate database_default)) as bytes from n where n not between 128 and 160 and n not between 55296 and 63743 and convert(varbinary(4), convert(nvarchar(4), convert(varchar(4), nchar(n) collate database_default))) = convert(varbinary(2), nchar(n))`;
  for (const [collation, encoding, ...fits] of [["Japanese_CI_AS", "Windows-31J", "日本", "ｱｲｳｴ"], ["Chinese_PRC_CI_AS", "GBK", "中国", "€€€€"], ["Korean_Wansung_CI_AS", "EUC-KR", "한국", "€ab"], ["Chinese_Taiwan_Stroke_CI_AS", "Big5", "台灣", "€ab"]] as const) {
    const db = await sqlserverDatabase("reylo_sqlserver_cast_bytes", undefined, {}, collation);
    try {
      const { recordset } = await db.pool.request().query(lengths);
      assert.ok(recordset.length > 7000, `${encoding} holds ${recordset.length} characters`);
      assert.deepEqual(recordset.filter(({ n, bytes }: { n: number; bytes: number }) => bytesIn(encoding, String.fromCharCode(n)) !== bytes), [], encoding);
      const cast = await built(project(db.url), "cast", "select :text::varchar(4) as text");
      for (const text of fits) {
        assert.deepEqual(await on(db.pool).run(cast, { text }), { text });
        await assert.rejects(async () => on(db.pool).run(cast, { text: `${text}a` }), /varchar\(4\), at most 4 bytes; got 5,/);
      }
    } finally {
      await db.drop();
    }
  }
});

test("SQL Server: a decimal its type would round or refuse is compared as it is, and rounded where it is written", { skip: sqlserverLive, timeout: 120_000 }, async () => {
  const db = await sqlserverDatabase("reylo_sqlserver_decimals", "create table prices (id int not null primary key, price decimal(12, 2) not null, cash money not null); insert into prices values (1, 9.99, 9.9999), (2, 10, 10), (3, 0, 0);");
  try {
    const root = project(db.url);
    let n = 0;
    const found = async (where: string, ...values: string[]) => {
      const q = await built(root, `found${n++}`, `select id from prices where ${where} order by id`);
      const rows = [];
      for (const v of values) rows.push(((await on(db.pool).run(q, { v })) as { id: number }[]).map((r) => r.id));
      return rows;
    };
    const values = ["9.99", "9.990", "9.994", "9.995", "0.001", "-0.004", "10.0000", "99999999999", "1e-7", "9.99e0"];
    assert.deepEqual(await found("price = @v", ...values), [[1], [1], [], [], [], [], [2], [], [], [1]]);
    assert.deepEqual(await found("price in (@v, 500)", ...values), [[1], [1], [], [], [], [], [2], [], [], [1]]);
    assert.deepEqual(await found("price <> @v", "9.99", "9.994"), [[2, 3], [1, 2, 3]]);
    assert.deepEqual(await found("price >= @v", "9.99", "9.994", "9.995", "10"), [[1, 2], [2], [2], [2]]);
    assert.deepEqual(await found("cash = @v", "9.9999", "9.99995", "10"), [[1], [], [2]]);
    assert.deepEqual(await found("cash < @v", "9.99995"), [[1, 3]]);
    // Rounding may carry into another digit, 100.00 here.
    assert.deepEqual(await found("cash < round(@v, 2)", "99.99567"), [[1, 2, 3]]);
    const write = await built(root, "write", "update prices set price = @price, cash = @cash output cast(inserted.price as varchar(20)) as price, convert(varchar(20), inserted.cash, 2) as cash where id = 3");
    for (const [price, cash, as] of [["9.995", "0.00005", { price: "10.00", cash: "0.0001" }], ["-9.994", "1.23454", { price: "-9.99", cash: "1.2345" }]] as const) assert.deepEqual(await on(db.pool).run(write, { price, cash }), as);
  } finally {
    await db.drop();
  }
});

test("SQL Server: what is computed from a decimal parameter has the digits it has with the number written there", { skip: sqlserverLive, timeout: 120_000 }, async () => {
  const db = await sqlserverDatabase("reylo_sqlserver_rates", "create table fx (id int not null primary key, amount decimal(18, 2) not null, unit decimal(19, 4) not null, cash money not null, total decimal(18, 2) null); insert into fx values (1, 146.34, 146.34, 146.34, null), (2, 488.53, 488.53, 488.53, null);", { decimalAsString: true });
  try {
    const root = project(db.url);
    const text = async (name: string, value: string, given: object) => await on(db.pool).run(await built(root, name, `select cast(${value} as varchar(60)) from fx where id = :id`), given);
    // As numeric(38, 19) each product has 6 decimals, and rounds to a cent more.
    for (const [id, rate, cents, exact] of [[1, "1.08347", "158.55", "158.5549998"], [2, 0.92415, "451.47", "451.4749995"]] as const) {
      for (const [c, from] of [["amount", "amount"], ["unit", "unit"], ["cash", "cast(cash as decimal(19, 4))"]] as const) {
        assert.equal(await text(`cents_${c}`, `cast(round(${from} * :rate, 2) as decimal(18, 2))`, { id, rate }), cents, c);
        assert.equal(await text(`exact_${c}`, `cast(${from} * :rate as decimal(30, 7))`, { id, rate }), exact, c);
      }
      await on(db.pool).run(await built(root, "store", "update fx set total = round(amount * :rate, 2) where id = :id"), { id, rate });
    }
    assert.deepEqual((await db.pool.request().query("select cast(total as varchar(20)) as total from fx order by id")).recordset.map((r: { total: string }) => r.total), ["158.55", "451.47"]);
    // Where the product is out of sight of the parameter, in a call, a named column or an assignment that multiplies.
    for (const [name, rate] of Object.entries({ call: "isnull(:rate, 1.0)", rounded: "round(:rate, 5)", named: "(select p.x from (select :rate as x) p)" })) assert.equal(await text(`in_${name}`, `cast(round(amount * ${rate}, 2) as decimal(18, 2))`, { id: 1, rate: "1.08347" }), "158.55", name);
    for (const [name, rate] of Object.entries({ call: "isnull(:pct / 100.0, 0)", conditional: "case when amount > 0 then :pct / 100.0 else 0 end", named: "(select p.x from (select :pct / 100.0 as x) p)" })) assert.equal(await text(`divided_in_${name}`, `cast(round(amount * (1 + ${rate}), 2) as decimal(18, 2))`, { id: 1, pct: "8.347" }), "158.55", name);
    await db.pool.request().batch("update fx set total = amount where id = 1");
    await on(db.pool).run(await built(root, "times", "update fx set total *= :rate where id = :id"), { id: 1, rate: "1.08347" });
    assert.equal((await db.pool.request().query("select cast(total as varchar(20)) as total from fx where id = 1")).recordset[0].total, "158.55");
    await db.pool.request().batch("update fx set total = 0 where id = 1");
    await on(db.pool).run(await built(root, "adds", "update fx set total += round(cast(37295.41 as money) - cast(37295.41 as money) / (1 + :tax), 2) where id = :id"), { id: 1, tax: "0.0725" });
    assert.equal((await db.pool.request().query("select cast(total as varchar(20)) as total from fx where id = 1")).recordset[0].total, "2521.13");
    const inserted = await built(root, "inserted", "insert into fx (id, amount, unit, cash) output cast(cast(round(inserted.amount * (1 + :pct / 100.0), 2) as decimal(18, 2)) as varchar(20)) as cents values (:id, 146.34, 146.34, 146.34)");
    assert.deepEqual(await on(db.pool).run(inserted, { id: 3, pct: "8.347" }), { cents: "158.55" });
    // One no product takes leaves room for the value isnull() gives its type to, and a money's text stays a money's.
    assert.equal(await text("either", "cast(isnull(case when id = 2 then :x end, amount) as decimal(18, 2))", { id: 1, x: "9.99" }), "146.34");
    assert.equal(await text("discounted", "cast(isnull(amount * (1 - :pct), amount) as decimal(18, 3))", { id: 1, pct: "0.1" }), "131.706");
    assert.equal(await text("joined", "cast((select isnull(s.x, amount) from (select 1 as n) o left join (select :x as x) s on fx.id = 2) as decimal(18, 2)) + cast(unit * 0 as decimal(18, 2))", { id: 1, x: "9.99" }), "146.34");
    assert.equal(await text("plus", "concat('$', cash + :x)", { id: 1, x: "5.25" }), "$151.59");
    // Where a product takes that value, no digits serve both, so the statement says them.
    const either = (rate: string) => `cast(round(amount * isnull(case when id = 1 then ${rate} end, unit), 2) as decimal(18, 2))`;
    await assert.rejects(built(root, "uncast", `select ${either(":rate")} as v from fx`), /SQL Server can't tell how many digits :rate has, and the result depends on it/);
    await assert.rejects(built(root, "both", "select isnull(case when id = 2 then :rate end, amount) as v, amount * :rate as w from fx"), /SQL Server can't tell how many digits :rate has/);
    // Beside an int it is taken for one, which the other rows' amounts would be cut to.
    await assert.rejects(built(root, "whole", "select isnull(case when id = 2 then :rate end, amount) * id as v from fx"), /SQL Server takes :rate for a whole number/);
    assert.equal(await text("whole_said", "isnull(case when id = 2 then :rate::decimal(9, 2) end, amount) * id", { id: 1, rate: "9.99" }), "146.34");
    await assert.rejects(built(root, "written", "select convert(varchar(12), amount * :rate) as v from fx"), /SQL Server can't tell how many digits :rate has/);
    // What divides goes by its own digits too: tax taken out of a money, which has 4 decimals.
    assert.equal(await text("out", "cast(round(cast(37295.41 as money) - cast(37295.41 as money) / (1 + :tax), 2) as decimal(18, 2))", { id: 1, tax: "0.0725" }), "2521.13");

    assert.equal(await text("said", either("cast(:rate as decimal(12, 5))"), { id: 1, rate: "1.08347" }), "158.55");
    // A compound assignment is read as the value it gives.
    await db.pool.request().batch("update fx set total = 0 where id = 1");
    assert.deepEqual(await on(db.pool).run(await built(root, "adds_either", "update fx set total += isnull(case when id = 2 then :r end, amount) output cast(inserted.total as varchar(20)) as total where id = :id"), { id: 1, r: "9.99" }), { total: "146.34" });
    // As a money, a rate leaves the product 4 decimals, which round() then rounds again.
    assert.equal(await text("money", "cast(round(cast(2124.64 as money) * :rate, 2) as decimal(18, 2))", { id: 1, rate: "0.639" }), "1357.64");
    // An int's ten digits are factors too, and a quotient that is one keeps its digits.
    assert.equal(await text("line", "cast(round(cast(6 as int) * amount * :rate, 2) as decimal(18, 2))", { id: 1, rate: "1.06949" }), "939.05");
    assert.equal(await text("monthly", "cast(round(cast(1234567.89 as decimal(18, 2)) * (:apr / 12.0), 2) as decimal(18, 2))", { id: 1, apr: "0.05" }), "5144.03");
    // A quotient alone keeps its digits too.
    assert.equal(await text("third", "cast(:v / 3.0 as decimal(20, 15))", { id: 1, v: "100" }), "33.333333333333333");
    assert.equal(await text("minus_third", "cast(-:v / 3.0 as decimal(20, 15))", { id: 1, v: "1000" }), "-333.333333333333333");
  } finally {
    await db.drop();
  }
});

test("SQL Server: a column added in the place of one a migration removed, under select *, is not read as that one, whatever either is named", { skip: sqlserverLive, timeout: 120_000 }, async () => {
  const db = await sqlserverDatabase("reylo_sqlserver_place", "create table a (id int not null, city nvarchar(20)); insert into a values (1, 'Paris'); create table b (id int not null, [billing-code] nvarchar(20)); insert into b values (1, 'Paris')");
  try {
    for (const [table, was] of [["a", "nick"], ["b", "nick"], ["a", "display name"], ["b", "display name"]] as const) {
      const star = defineQuery({ dialect: "sqlserver", sql: `select * from ${table}`, params: [], columns: [["id", "int"], [was, "text"]], cardinality: "one" });
      for (let i = 0; i < 2; i++) assert.deepEqual(await on(db.pool).run(star), { id: 1, [was]: undefined }, `${was} from ${table}`);
    }
    // It names an expression with no alias as nothing.
    const mixed = defineQuery({ dialect: "sqlserver", sql: "select a.*, upper(city) from a", params: [], columns: [["id", "int"], ["nick", "text"], ["", "text"]], cardinality: "one" });
    assert.deepEqual(await on(db.pool).run(mixed), { id: 1, nick: undefined, "": "PARIS" });
  } finally {
    await db.drop();
  }
});

test("SQL Server: a column is read by the type the result says it has only where the query holds it, so one a migration added or moved that the pool can't read exactly fails no other query", async () => {
  type Given = readonly [name: string, type: string, value: unknown];
  const id: Given = ["id", "int", 101], tax: Given = ["tax", "int", 12];
  const pool = (...columns: Given[]) => {
    const recordset = [columns.map(([, , value]) => value)];
    return { connect() {}, request: () => ({ input() {}, query: async () => ({ recordset, recordsets: [recordset], columns: [columns.map(([name, declaration]) => ({ name, scale: 4, type: { declaration } }))] }) }) };
  };
  const query = (columns: [string, string][] | undefined, more: object = {}) => defineQuery({ dialect: "sqlserver", sql: "select * from charges", params: [], ...(columns && { columns }), cardinality: "one", ...more } as never);
  const added = query([["id", "int"], ["tax", "int"]]);
  const offset = new Date(0), inexact: [string, unknown][] = [["decimal", 5.5], ["numeric", 5.5], ["money", 3.5], ["smallmoney", 3.5], ["datetimeoffset", offset], ["date", "2026-01-02"]];
  for (const [type, value] of inexact) {
    const discount: Given = ["discount", type, value], refusal = new RegExp(`Column "discount" is a SQL Server (?:decimal|${type})`);
    for (const columns of [[id, tax, discount], [id, discount, tax], [discount, tax, id]]) {
      const at = `${type} in ${columns.map(([name]) => name)}`;
      assert.deepEqual(await on(pool(...columns)).run(added), { id: 101, tax: 12 }, at);
      // One the query holds is refused wherever it is, and every column of a query that declares none is held.
      await assert.rejects(async () => on(pool(...columns)).run(query([["id", "int"], ["discount", "text"]])), refusal, at);
      await assert.rejects(async () => on(pool(...columns)).run(query(undefined)), refusal, at);
      // A statement that returns nothing holds no column of what a trigger selects.
      assert.equal(await on(pool(...columns)).run(query(undefined, { cardinality: "none" })), undefined, at);
      assert.equal(await on(pool(...columns)).run(query([], { cardinality: "none" })), undefined, at);
    }
    await assert.rejects(async () => on(pool(["", type, value])).run(query([["", "text"]], { value: true })), /is a SQL Server/, `${type} alone`);
    // Of two columns of one name, a row holds the last one's value, whether the query declares them or not.
    for (const twice of [query([["discount", "text"], ["discount", "int"]]), query(undefined)]) {
      assert.deepEqual(await on(pool(discount, ["discount", "int", 7])).run(twice), { discount: 7 }, `${type} twice`);
      await assert.rejects(async () => on(pool(["discount", "int", 7], discount)).run(twice), refusal, `${type} last`);
    }
  }
  // Each column a query holds is still read by its own type, wherever it moved.
  const moved = query([["big", "int8"], ["uid", "text"], ["zoned", "timestamptz"]]);
  const zoned = Object.assign(new Date("2026-01-01T21:34:05.123Z"), { offsetMinutes: 330 });
  const given: Given[] = [["big", "bigint", "9007199254740993"], ["uid", "uniqueidentifier", "6f9619ff-8b86-d011-b42d-00c04fc964ff"], ["zoned", "datetimeoffset", zoned]];
  for (const columns of [given, [...given].reverse(), [given[2]!, id, given[0]!, tax, given[1]!]]) {
    assert.deepEqual(await on(pool(...columns)).run(moved), { big: 9007199254740993n, uid: "6F9619FF-8B86-D011-B42D-00C04FC964FF", zoned: "2026-01-02T03:04:05.1230+05:30" });
  }
});

test("SQL Server: a column a migration adds, which the pool can't read exactly, fails no built or defined query that does not hold it, a write's output included, on a pool and in a transaction", { skip: sqlserverLive, timeout: 120_000 }, async () => {
  const layout = (...columns: string[]) => `drop table if exists charges; create table charges (${columns.join(", ")}); insert into charges (id, tax) values (1, 12);`;
  const id = "id int not null primary key", tax = "tax int not null";
  const db = await sqlserverDatabase("reylo_sqlserver_added", layout(id, tax) + "create table noted (id int not null primary key);");
  const loose = await db.connect({ decimalAsString: false });
  try {
    const root = project(db.url);
    const read = "select * from charges where id = :id", write = "insert into charges (id, tax) output inserted.* values (:id, :tax)", silent = "insert into noted (id) values (:id)";
    const inputs = Object.fromEntries(["id", "tax"].map((name) => [name, { type: { kind: "integer", bits: 32, label: "int" }, nullable: false }]));
    const defined = (sql: string, params: string[]) => defineTest({ dialect: "sqlserver", sql, params, inputs, columns: [["id", "int"], ["tax", "int"]], cardinality: "one" } as never);
    const queries = [
      ["built", await built(root, "read", read), await built(root, "write", write)],
      ["defined", defined(read, ["id"]), defined(write, ["id", "tax"])],
    ] as const;
    const note = await built(root, "silent", silent);
    const stored = async () => (await db.pool.request().query("select count(*) as n from charges")).recordset[0].n;
    for (const extra of ["discount decimal(10, 2) not null default 5.5", "discount money not null default 3.5", "discount datetimeoffset(3) not null default '2026-01-02T03:04:05.123+05:30'"]) {
      for (const columns of [[id, tax, extra], [id, extra, tax], [extra, tax, id]]) {
        await db.pool.request().batch(layout(...columns));
        const at = columns.map((c) => c.split(" ", 2).join(" ")).join(", ");
        let n = 1;
        for (const [how, select, insert] of queries) {
          assert.deepEqual(await on(loose).run(select, { id: 1 }), { id: 1, tax: 12 }, `${how}: ${at}`);
          assert.deepEqual(await on(loose).run(insert, { id: ++n, tax: n }), { id: n, tax: n }, `${how}, written: ${at}`);
          await on(loose).transaction(async (tx: any) => {
            assert.deepEqual(await tx.run(select, { id: 1 }), { id: 1, tax: 12 }, `${how}, in a transaction: ${at}`);
            assert.deepEqual(await tx.run(insert, { id: ++n, tax: n }), { id: n, tax: n }, `${how}, written in a transaction: ${at}`);
          });
          assert.equal(await stored(), n, `${how}: ${at}`);
        }
        if (!extra.includes("offset")) await assert.rejects(async () => on(loose).run(defineTest({ dialect: "sqlserver", sql: "select discount from charges where id = :id", params: ["id"], inputs, columns: [["discount", "decimal"]], cardinality: "one" } as never), { id: 1 }), /Column "discount" is a SQL Server decimal, which tedious gave as/, at);
      }
    }
    await db.pool.request().batch("create trigger answers on noted after insert as select cast(1.5 as decimal(3, 2)) as extra");
    assert.equal(await on(loose).run(note, { id: 1 }), undefined);
    assert.equal((await db.pool.request().query("select count(*) as n from noted")).recordset[0].n, 1);
  } finally {
    await loose.close();
    await db.drop();
  }
});
