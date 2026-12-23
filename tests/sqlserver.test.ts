import { test } from "node:test";
import assert from "node:assert/strict";
import { createSocket } from "node:dgram";
import { mkdirSync, mkdtempSync, realpathSync, symlinkSync, writeFileSync } from "node:fs";
import { connect, createServer, type AddressInfo, type Socket } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { Session } from "../src/analyze.ts";
import { sqlModule } from "../src/loader.ts";
import { sqlserver } from "../src/decode-sqlserver.ts";
import { DRIVERS, INDEX, ROOT, declarations, sqlserverDatabase, sqlserverLive, transform } from "./helpers.ts";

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
    return (await import(pathToFileURL(out).href)).default;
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
    assert.deepEqual(plain(await native.run(db.pool, { id: 1 })), { id: 1, flag: true, big: 9007199254740993n });
    if (await exactDriver(db)) {
      assert.deepEqual(plain(await q.run(db.pool, { id: 1 })), ROW_1);
      assert.deepEqual(plain(await q.run(db.pool, { id: 2 })), ROW_2);
      assert.equal(await q.run(db.pool, { id: 3 }), null);
      const tx = new db.mssql.Transaction(db.pool);
      await tx.begin();
      assert.deepEqual(plain(await q.run(tx, { id: 1 })), ROW_1, "in a transaction");
      await tx.rollback();
      assert.deepEqual(plain(await q.run(new db.mssql.Request(db.pool), { id: 1 })), ROW_1, "on a request");
    } else {
      await assert.rejects(q.run(db.pool, { id: 1 }), /Column "amount" is a SQL Server decimal, which tedious gave as 12345678\.1234: Reylo returns its exact text, which tedious gives with the pool's options\.decimalAsString set to true\./);
    }
    // A pool that reads decimals as numbers is refused, never rounded.
    const loose = await db.connect({ decimalAsString: false });
    try {
      await assert.rejects(q.run(loose, { id: 1 }), /Column "amount" is a SQL Server decimal, which tedious gave as 12345678\.1234/);
      assert.deepEqual(plain(await built(root, "small", "select id, flag, big from t where id = :id").then((s) => s.run(loose, { id: 1 }))), { id: 1, flag: true, big: 9007199254740993n });
    } finally {
      await loose.close();
    }
    // A pool that reads dates in the process's time zone is refused.
    const local = await db.connect({ useUTC: false });
    try {
      await assert.rejects(q.run(local, { id: 1 }), /reylo reads SQL Server's dates and times in UTC/);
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
    insert people values (1, 5), (2, 7);
    insert posts values (10, 1, 5);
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
      "remove_joined.sql": "delete b output deleted.author from posts b join people p on p.id = b.author where p.id = :person and b.id = :id",
      "cased.sql": "select P.ID as person from People p where ID = :id",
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
    assert.equal(types(out["assign.sql"]!).params, `{ id: ${person} }`);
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
    assert.deepEqual(types(out["remove_joined.sql"]!), { params: `{ person: ${person}; id: ${post} }`, row: `{ author: ${person} | null }` });
    assert.deepEqual(types(out["cased.sql"]!), { params: `{ id: ${person} }`, row: `{ person: ${person} }` });
    assert.doesNotMatch(out["with.sql"]!, /Id</);
    const joined = await built(root, "joined", queries["joined.sql"]);
    assert.deepEqual(plain(await joined.run(db.pool, { a: 1, b: 2 })), [{ person: 1, post: 10, author: 1 }, { person: 2, post: null, author: null }]);
    const write = await built(root, "write", queries["write.sql"]);
    assert.deepEqual(plain(await write.run(db.pool, { id: 11, author: 2 })), { id: 11, author: 2 });
    writeFileSync(join(root, ".reylo.yaml"), "js:\n  brand_ids: false\n");
    const plainTypes = await declarations(root, { "joined.sql": queries["joined.sql"], "write.sql": queries["write.sql"], "scalar.sql": queries["scalar.sql"], "assign.sql": queries["assign.sql"] });
    assert.equal(types(plainTypes["scalar.sql"]!).row, "number");
    assert.equal(types(plainTypes["assign.sql"]!).params, "{ id: number }");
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
  const int = (label: string) => ({ kind: "integer", bits: 32, label }) as never;
  for (const label of ["int", "smallint", "tinyint"]) {
    for (const v of [3, -0, 3n]) assert.equal(sqlserver.encode(int(label), "int4", v, "id"), v);
    for (const v of [3.5, "3", "", true, Number.NaN]) assert.throws(() => sqlserver.encode(int(label), "int4", v, "id"), { name: "TypeError", message: `Parameter "id" is a SQL Server ${label}, which takes a whole number; got ${typeof v === "string" ? JSON.stringify(v) : String(v)}.` });
  }
  // A bigint's own BigInt() refuses a fraction, and every other type binds as before.
  assert.equal(sqlserver.encode(int("bigint"), "int8", 3.5, "id"), 3.5);
});

test("SQL Server: a fixed-width parameter that affects the result cannot switch to a variable-width declaration", async () => {
  const request = { input: assert.fail, query: assert.fail, batch: assert.fail };
  for (const [label, value, target] of [["char", "abcd", "varchar"], ["nchar", "😀😀", "nvarchar"], ["binary", new Uint8Array(4), "varbinary"]] as const) {
    const type = { kind: label === "binary" ? "bytes" : "string", label, size: { exact: 3 } };
    const query = { inputs: { x: { type, bindLength: 3 } }, libraries: { mssql: {} } };
    await assert.rejects(sqlserver.run(request as never, query as never, { names: ["x"], values: [value], text: "", marks: undefined }), new RegExp(`${label}\\(3\\).*${target}\\(max\\)`));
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
    assert.deepEqual(plain(await q.run(db.pool, values)), { id: 3 });
    const back = await built(root, "back", "select big, label, title, raw, uid, day, at, stamp from t where id = :id");
    assert.deepEqual(plain(await back.run(db.pool, { id: 3 })), { big: 9223372036854775807n, label: values.label, title: values.title, raw: { bytes: [1, 2, 3] }, uid: "00000000-0000-0000-0000-000000000001", day: "9999-12-31", at: "00:00:00.001", stamp: "2026-01-02T03:04:05.1234567" });
    // A datetimeoffset keeps the offset it was given on any tedious, read here as numbers and text.
    const offset = await built(root, "offset", "select datepart(tz, zoned) as tz, cast(cast(zoned as datetime2(3)) as nvarchar(30)) as local from t where id = :id");
    assert.deepEqual(plain(await offset.run(db.pool, { id: 3 })), { tz: -420, local: "2026-01-02 03:04:05.123" });
    if (exact) {
      const decimals = await built(root, "decimals", "select amount, zoned from t where id = :id");
      assert.deepEqual(plain(await decimals.run(db.pool, { id: 3 })), { amount: "-99999999.9999", zoned: "2026-01-02T03:04:05.123-07:00" });
    }
    // A decimal a double holds is bound on any tedious; one it doesn't, only where tedious writes it exactly.
    // Both the decimal check and the statement need buffered rows, even on a streaming pool.
    db.pool.config.stream = true;
    db.pool.config.arrayRowMode = true;
    const wide = await built(root, "wide", "select cast(cast(:d as decimal(38, 10)) as nvarchar(50)) as d");
    assert.deepEqual(await wide.run(db.pool, { d: "12.5" }), { d: "12.5000000000" });
    if (exact) assert.deepEqual(await wide.run(db.pool, { d: "1234567890123456789.0123456789" }), { d: "1234567890123456789.0123456789" });
    else await assert.rejects(wide.run(db.pool, { d: "1234567890123456789.0123456789" }), /Parameter "d" is a SQL Server decimal, which tedious would write as 1234567890123456800: Reylo binds its exact text, which tedious writes with the pool's options\.decimalAsString set to true\./);
    // A day, a time or an offset the calendar lacks is refused, as SQL Server refuses its text, rather than rolled onto another and stored.
    await assert.rejects(q.run(db.pool, { ...values, id: 4, day: "2026-02-30" }), /Parameter "day" is a SQL Server date, and "2026-02-30" is not its text/);
    await assert.rejects(q.run(db.pool, { ...values, id: 4, at: "24:00:00" }), /Parameter "at" is a SQL Server time, and "24:00:00" is not its text/);
    await assert.rejects(q.run(db.pool, { ...values, id: 4, stamp: "2026-02-30T03:04:05" }), /Parameter "stamp" is a SQL Server datetime2, and "2026-02-30T03:04:05" is not its text/);
    await assert.rejects(q.run(db.pool, { ...values, id: 4, zoned: "2026-02-30T03:04:05Z" }), /Parameter "zoned" is a SQL Server datetimeoffset, and "2026-02-30T03:04:05Z" is not its text/);
    await assert.rejects(q.run(db.pool, { ...values, id: 4, zoned: "2026-01-02T03:04:05+05:60" }), /Parameter "zoned" is a SQL Server datetimeoffset/);
    const leap = await built(root, "leap", "select cast(:day as date) as day");
    assert.deepEqual(plain(await leap.run(db.pool, { day: "2024-02-29" })), { day: "2024-02-29" });
    // A text or binary value longer than its column is the server's to meet: no match, or error 2628 on a write
    // (a binary's trailing zeros are cut without one, as a text's trailing spaces are).
    const byLabel = await built(root, "by_label", "select id from t where label = :label");
    assert.deepEqual(plain(await byLabel.run(db.pool, { label: values.label })), [{ id: 3 }]);
    assert.deepEqual(await byLabel.run(db.pool, { label: values.label + "y" }), []);
    const byCode = await built(root, "by_code", "select id from t where code = :code");
    assert.deepEqual(await byCode.run(db.pool, { code: "abcd" }), []);
    await assert.rejects(q.run(db.pool, { ...values, id: 5, label: values.label + "y" }), (e: any) => e.number === 2628);
    await assert.rejects(q.run(db.pool, { ...values, id: 6, title: values.title + "😀" }), (e: any) => e.number === 2628);
    await assert.rejects(q.run(db.pool, { ...values, id: 7, raw: new Uint8Array(9).fill(1) }), (e: any) => e.number === 2628);
    // A value tedious would truncate for an integer is refused: a fraction would match the row it is not, and "" the row 0.
    const byId = await built(root, "by_id", "select id from t where id = :id");
    assert.deepEqual(plain(await byId.run(db.pool, { id: 3 })), { id: 3 });
    await assert.rejects(byId.run(db.pool, { id: 3.5 }), /Parameter "id" is a SQL Server int, which takes a whole number; got 3\.5\./);
    await assert.rejects(byId.run(db.pool, { id: "" as never }), /Parameter "id" is a SQL Server int, which takes a whole number; got ""\./);
    const bySmall = await built(root, "by_small", "select id from t where small = :small");
    await assert.rejects(bySmall.run(db.pool, { small: -1.5 }), /Parameter "small" is a SQL Server smallint, which takes a whole number; got -1\.5\./);
    // A time's text that is none is refused before anything is sent.
    await assert.rejects(q.run(db.pool, { ...values, id: 4, day: "tomorrow" }), /Parameter "day" is a SQL Server date, and "tomorrow" is not its text/);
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
    assert.deepEqual(await bounded.run(db.pool, { x }), { bytes: 8000 });
    await assert.rejects(bounded.run(db.pool, { x: x + "y" }), /Parameter "x".*nvarchar\(4000\).*nvarchar\(max\)/);
    assert.deepEqual(await wide.run(db.pool, { x: x + "y" }), { bytes: 8004n });
    const local = await built(root, "local", "declare @p_01 int = 1; " + sql + " where @p_01 = 1");
    await assert.rejects(local.run(db.pool, { x: x + "y" }), /nvarchar\(4000\)/);
    const conditional = await built(root, "conditional", "if :x = N'a' select 1 as n else select 2 as n");
    assert.deepEqual(plain(await conditional.run(db.pool, { x: x + "y" })), [{ n: 2 }]);
    assert.throws(() => bounded["~standard"].query.encode({ x: "abc" }), /SQL Server declaration.*\.run\(\)/);
    assert.deepEqual(wide["~standard"].query.encode({ x: x + "y" }), [x + "y"]);
    const stream = (async function* () { yield "x"; })();
    await assert.rejects(bounded.run(db.pool, { x: stream }), /string with a known length/);
    const repeated = await built(root, "repeated", "select cast(:id as int) as id, cast(:x as nvarchar(4000)) as shown, datalength(:x + N'x') as bytes");
    const request = db.pool.request();
    await assert.rejects(repeated.run(request, { id: 1, x: x + "y" }), /nvarchar\(4000\)/);
    assert.deepEqual(Object.keys(request.parameters), []);
    const write = await built(root, "write", "delete from t where id = 1; " + sql);
    await assert.rejects(write.run(db.pool, { x: x + "y" }), /nvarchar\(4000\)/);
    assert.equal((await db.pool.request().query("select count(*) as n from t where id = 1")).recordset[0].n, 1);
    const text = await built(root, "text", "select datalength(:x + 'x') as bytes");
    assert.deepEqual(await text.run(db.pool, { x: "a".repeat(8000) }), { bytes: 8000 });
    await assert.rejects(text.run(db.pool, { x: "a".repeat(8001) }), /varchar\(8000\).*varchar\(max\)/);
    const binary = await built(root, "binary", "select datalength(:x + 0x01) as bytes");
    assert.deepEqual(await binary.run(db.pool, { x: new Uint8Array(8000) }), { bytes: 8000 });
    await assert.rejects(binary.run(db.pool, { x: new Uint8Array(8001) }), /varbinary\(8000\).*varbinary\(max\)/);
    const streamed = Object.assign(Buffer.from([1]), { async *[Symbol.asyncIterator]() { yield Buffer.from([2]); } });
    await assert.rejects(binary.run(db.pool, { x: streamed }), /Uint8Array with a known length/);
    const custom = Object.assign(Buffer.from([0, 1, 2]).subarray(1), { valueOf: () => stream });
    assert.deepEqual(await binary.run(db.pool, { x: custom }), { bytes: 3 });
    const lookup = await built(root, "lookup", "select id from t where title = :x");
    assert.deepEqual(await lookup.run(db.pool, { x: x + "y" }), []);
    const alias = await built(root, "alias", "select q.bytes from (select 'bytes' = datalength(:x + N'x')) q");
    await assert.rejects(alias.run(db.pool, { x: x + "y" }), /nvarchar\(4000\)/);
    const pattern = " from t where title like N'%' + :term + N'%'";
    const search = await built(root, "search", "select id" + pattern);
    assert.deepEqual(search["~standard"].query.encode({ term: "llo" }), ["llo"]);
    assert.deepEqual(plain(await search.run(db.pool, { term: "llo" })), [{ id: 1 }]);
    const projected = await built(root, "projected", "select datalength(:term + N'x') as bytes" + pattern);
    assert.throws(() => projected["~standard"].query.encode({ term: "llo" }), /SQL Server declaration/);
    await assert.rejects(projected.run(db.pool, { term: x + "y" }), /nvarchar\(4000\)/);
    // A variable OPENJSON path does not make either filter affect the result type.
    const start = "declare @path nvarchar(20) = N'$.items'; select ";
    const from = " from t cross apply openjson(N'{\"items\":[1]}', @path) j ";
    const filtered = await built(root, "filtered", start + "t.id" + from + "where t.title = :term and t.label = :label");
    const filters = { term: ROW_1.title, label: ROW_1.label };
    assert.deepEqual(filtered["~standard"].query.encode(filters), [filters.term, filters.label]);
    assert.deepEqual(plain(await filtered.run(db.pool, filters)), [{ id: 1 }]);
    // UNICODE returns int for either declaration, with or without a separate filter.
    const code = start + "unicode(:term + N'x') as code" + from;
    const stable = await built(root, "stable", code);
    assert.deepEqual(stable["~standard"].query.encode({ term: "a" }), ["a"]);
    const narrowed = await built(root, "narrowed", code + "where t.title = :title");
    assert.deepEqual(narrowed["~standard"].query.encode({ term: "a", title: ROW_1.title }), ["a", ROW_1.title]);
    assert.deepEqual(plain(await narrowed.run(db.pool, { term: "a".repeat(4001), title: ROW_1.title })), [{ code: 97 }]);
    const independent = await built(root, "independent", "select unicode(:term + N'x') as code, (select 1 as id for json path) as doc");
    assert.deepEqual(independent["~standard"].query.encode({ term: "a" }), ["a"]);
    // The outer JSON stays nvarchar(max) even when an inner int becomes bigint.
    const nested = await built(root, "nested", "select (select datalength(:term + N'x') as bytes for json path) as doc");
    assert.throws(() => nested["~standard"].query.encode({ term: "a" }), /SQL Server declaration/);
    const unparsed = await built(root, "unparsed", start + "t.id" + from + "where title = :term option (recompile)");
    assert.deepEqual(unparsed["~standard"].query.encode({ term: "llo" }), ["llo"]);
    const changing = await built(root, "changing", start + "datalength(:term + N'x') as bytes" + from + "option (recompile)");
    assert.throws(() => changing["~standard"].query.encode({ term: "llo" }), /SQL Server declaration/);
    const mixed = await built(root, "mixed", start + "datalength(:b + N'y') as bytes" + from + "where t.title = :a");
    await assert.rejects(mixed.run(db.pool, { a: "a", b: x + "y" }), /Parameter "b".*nvarchar\(4000\)/);
  } finally {
    await db.drop();
  }
});

test("SQL Server: varchar parameters count bytes in the database's code page", { skip: sqlserverLive, timeout: 120_000 }, async () => {
  for (const [collation, letter, limit] of [["French_CI_AS", "é", 8000], ["Cyrillic_General_100_CI_AS", "Ж", 8000], ["Japanese_CI_AS", "あ", 4000], ["Latin1_General_100_CI_AS_SC_UTF8", "é", 4000]] as const) {
    const db = await sqlserverDatabase("reylo_sqlserver_bytes", undefined, {}, collation);
    try {
      const text = await built(project(db.url), "bytes", "select datalength(:x + 'x') as bytes");
      assert.deepEqual(await text.run(db.pool, { x: letter.repeat(limit) }), { bytes: 8000 });
      const request = db.pool.request();
      await assert.rejects(text.run(request, { x: letter.repeat(limit + 1) }), /varchar\(8000\).*varchar\(max\)/);
      assert.deepEqual(Object.keys(request.parameters), []);
      if (collation === "Japanese_CI_AS") {
        await db.pool.request().query("create table log_entries (id int)");
        const write = await built(project(db.url), "write", "insert into log_entries values (1); select datalength(:x + 'x') as bytes");
        const controller = new AbortController();
        const pending = write.run(request, { x: letter.repeat(3000) }, { signal: controller.signal });
        controller.abort();
        await assert.rejects(pending, (e) => e === controller.signal.reason);
        assert.deepEqual(Object.keys(request.parameters), []);
        assert.equal((await db.pool.request().query("select count(*) as n from log_entries")).recordset[0].n, 0);
        // A new probe would inherit streaming even when the caller's request opted out.
        db.pool.config.stream = true;
        request.stream = false;
        request.arrayRowMode = false;
        const pair = await built(project(db.url), "pair", "select datalength(:a + 'x') as a, datalength(:b + 'x') as b");
        assert.deepEqual(await pair.run(request, { a: letter.repeat(3000), b: "ｱ".repeat(7999) }), { a: 6001, b: 8000 });
        assert.equal(request.arrayRowMode, false);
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
    const rows = plain(await q.run(db.pool, {})) as { rows: { id: number; flag: boolean; label?: string }[]; o: unknown }[];
    assert.deepEqual(rows[0]!.rows, [{ id: 1, label: "hello", flag: true, money: { amount: "12345678.1234" } }]);
    assert.deepEqual([rows[1]!.rows[0]!.id, rows[1]!.rows[0]!.flag, "label" in rows[1]!.rows[0]!], [2, false, false]);
    assert.deepEqual(rows[0]!.o, { id: 1, title: "héllo 😀" });
    assert.deepEqual(rows[1]!.o, { id: 2, title: null });
    // ISNULL already preserves an embedded array on SQL Server 2022, without an aggregate.
    const wrapped = await built(root, "wrapped_prices", "select json_object('prices': isnull(json_array(price), '[]')) as doc from t order by id");
    assert.deepEqual(plain(await wrapped.run(db.pool)), [{ doc: { prices: ["922337203685477.5807"] } }, { doc: { prices: [] } }]);
    const unsafe = await built(root, "wrapped_ids", "select json_object('ids': isnull(json_array(big), '[]')) as doc from t order by id");
    await assert.rejects(unsafe.run(db.pool, {}), /Column "doc" holds, inside its JSON at \/ids\/0, the integer .*past 2\^53 - 1/);
    // SQL Server 2025 adds JSON_OBJECTAGG and JSON_ARRAYAGG. As with FOR JSON, the server sends its digits as text.
    const version = await db.pool.request().query("select cast(serverproperty('ProductMajorVersion') as int) as major");
    if (version.recordset[0].major >= 17) {
      const maps = "select json_objectagg(id : amount) as amounts, json_objectagg(id : amount absent on null) as present from t";
      const mapped = await declarations(root, { "maps.sql": maps });
      assert.equal(types(mapped["maps.sql"]!).row, "{ amounts: { [key: string]: string | null } | null; present: { [key: string]: string } | null }");
      const read = await built(root, "maps", maps);
      assert.deepEqual(plain(await read.run(db.pool)), { amounts: { "1": "12345678.1234", "2": null }, present: { "1": "12345678.1234" } });
      const nested = await built(root, "nested", "select json_object('by_id':json_objectagg(id :amount)) as doc from t");
      assert.deepEqual(plain(await nested.run(db.pool)), { doc: { by_id: { "1": "12345678.1234", "2": null } } });
      const correlated = await built(root, "correlated", "select (select json_objectagg(u.id : u.amount) from t u where u.id = t.id) as amounts from t order by id");
      assert.deepEqual(plain(await correlated.run(db.pool)), [{ amounts: { "1": "12345678.1234" } }, { amounts: { "2": null } }]);
      const outer = await built(root, "outer_value", "select (select json_objectagg('cost':amount)) as costs from t where id = 1");
      assert.deepEqual(plain(await outer.run(db.pool)), { costs: { cost: "12345678.1234" } });
      const grouped = await built(root, "outer_group", "select a.id, (select json_objectagg('cost' : a.amount)) as costs from t a group by a.id order by a.id");
      assert.deepEqual(plain(await grouped.run(db.pool)), [{ id: 1, costs: { cost: "12345678.1234" } }, { id: 2, costs: { cost: null } }]);
      const inputs = await built(root, "inputs", "select (select json_objectagg(b.k : b.v) from (values (a.id, a.amount)) b(k, v)) as amounts from t a order by a.id");
      assert.deepEqual(plain(await inputs.run(db.pool)), [{ amounts: { "1": "12345678.1234" } }, { amounts: { "2": null } }]);
      const defaults = await built(root, "defaults", `select json_object(
        'all':(select (json_objectagg(id : amount)) from t),
        'wrapped':(select isnull(json_objectagg(id : amount), '{}') from t),
        'empty':isnull((select json_objectagg(id : amount) from t where id < 0), '{}'),
        'text':(select coalesce(json_objectagg(id : amount), '{}') from t)
      ) as doc`);
      const doc = (await defaults.run(db.pool)).doc;
      assert.deepEqual(plain(doc.all), { "1": "12345678.1234", "2": null });
      assert.deepEqual(plain(doc.wrapped), plain(doc.all));
      assert.deepEqual(plain(doc.empty), {});
      assert.equal(typeof doc.text, "string");
      const empty = await built(root, "empty", maps + " where id < 0");
      assert.deepEqual(plain(await empty.run(db.pool)), { amounts: null, present: null });
      const wide = await built(root, "wide", "select json_objectagg(id : big) as quantities from t");
      await assert.rejects(wide.run(db.pool), /at \/1, the integer 9007199254740992/);
      const arrays = "select json_arrayagg(price order by id) as prices, json_arrayagg(label order by id null on null) as labels from t";
      const groupedArrays = "select flag, json_arrayagg(json_object('id': id, 'price': price) order by id) as items from t group by flag order by flag";
      const declared = await declarations(root, { "arrays.sql": arrays, "grouped.sql": groupedArrays });
      assert.equal(types(declared["arrays.sql"]!).row, "{ prices: string[] | null; labels: (string | null)[] | null }");
      assert.match(types(declared["grouped.sql"]!).row, /items: \{ id: number; price: string \| null \}\[\]/);
      const list = await built(root, "arrays", arrays);
      assert.deepEqual(plain(await list.run(db.pool, {})), { prices: ["922337203685477.5807"], labels: ["hello", null] });
      const buckets = await built(root, "grouped", groupedArrays);
      assert.deepEqual(plain(await buckets.run(db.pool, {})), [
        { flag: false, items: [{ id: 2, price: null }] },
        { flag: true, items: [{ id: 1, price: "922337203685477.5807" }] },
      ]);
      const emptyArray = await built(root, "empty_array", "select json_arrayagg(price) as prices from t where id > :above::int");
      assert.deepEqual(plain(await emptyArray.run(db.pool, { above: 1 })), { prices: [] });
      assert.deepEqual(plain(await emptyArray.run(db.pool, { above: 2 })), { prices: null });
      const outerArrays = await built(root, "outer_arrays", "select a.id, (select json_arrayagg(a.price)) as prices from t a group by a.id order by a.id");
      assert.deepEqual(plain(await outerArrays.run(db.pool)), [{ id: 1, prices: ["922337203685477.5807"] }, { id: 2, prices: [] }]);
      const big = await built(root, "big", "select json_arrayagg(big order by id) as ids from t");
      await assert.rejects(big.run(db.pool, {}), /Column "ids" holds, inside its JSON at \/0, the integer .*past 2\^53 - 1/);
      const arrayDefaults = await built(root, "array_defaults", `select json_arrayagg(isnull(json_array(price), '[]') order by id) as prices,
        json_arrayagg(coalesce(json_array(id), '[]') order by id) as strings from t`);
      assert.deepEqual(plain(await arrayDefaults.run(db.pool)), { prices: [["922337203685477.5807"], []], strings: ["[1]", "[2]"] });
      const mixed = await built(root, "mixed", `select g, json_objectagg(id : price) as prices, json_arrayagg(id order by id desc) as ids,
        json_object('n':count(*)) as summary from (select 1 as g, id, price from t) s group by g`);
      assert.deepEqual(plain(await mixed.run(db.pool)), [{ g: 1, prices: { "1": "922337203685477.5807", "2": null }, ids: [2, 1], summary: { n: 2 } }]);
      const scalar = await built(root, "scalar", `select json_object(
        'items':(select json_arrayagg(u.price) from t u where u.id < t.id),
        'empty':isnull((select json_arrayagg(price) from t where id < 0), '[]'),
        'text':(select coalesce(json_arrayagg(id order by id), '[]') from t)
      ) as doc from t order by id`);
      assert.deepEqual(plain(await scalar.run(db.pool)), [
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
    assert.deepEqual(plain(await b.run(db.pool, { start: 0 })), { id: 1, flag: true });
    const byTitle = await built(root, "byTitle", "exec dbo.by_title :title");
    assert.deepEqual(byTitle["~standard"].query.encode({ title: "hello" }), ["hello"]);
    const e = await built(root, "proc", "exec dbo.flags @min = @min");
    assert.deepEqual(plain(await e.run(db.pool, { min: 2 })), [{ id: 2, flag: false }]);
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
    assert.deepEqual(plain(await q.run(db.pool, { email: "ada@example.com" })), [{ id: 1 }]);
    assert.deepEqual(plain(await q.run(db.pool, { email: null })), [{ id: 1 }, { id: 2 }, { id: 3 }]);
    assert.deepEqual(plain(await q.run(db.pool, {})), [{ id: 1 }, { id: 2 }, { id: 3 }]);
    const b = await built(root, "bare", bare);
    assert.deepEqual(b["~standard"].query.encode({ email: "ada@example.com" }), ["ada@example.com"]);
    await assert.rejects(b.run(db.pool, { email: null }), /Parameter "email" is null/);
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
    assert.deepEqual(plain(await items.run(db.pool, { doc: "[1]" })), [{ value: "1" }]);
    const insert = await built(root, "dupe", "insert into t (id, flag) values (:id, 0)");
    await assert.rejects(insert.run(db.pool, { id: 1 }), (e: any) => e.name === "RequestError" && e.number === 2627);
    const { error } = await insert.try(db.pool, { id: 1 });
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
