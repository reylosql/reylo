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
      params: "{ id: number }",
      row: "{ id: number; flag: boolean; tiny: number | null; small: number | null; big: bigint | null; amount: string | null; price: string | null; ratio: number | null; single: number | null; code: string | null; label: string | null; title: string | null; body: string | null; raw: Uint8Array | null; uid: string | null; day: string | null; at: string | null; stamp: string | null; zoned: string | null; legacy: string | null; minute: string | null }",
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

test("SQL Server: an int, smallint or tinyint parameter takes a whole number or a bigint, which tedious binds as it is, and refuses what it would truncate", () => {
  const int = (label: string) => ({ kind: "integer", bits: 32, label }) as never;
  for (const label of ["int", "smallint", "tinyint"]) {
    for (const v of [3, -0, 3n]) assert.equal(sqlserver.encode(int(label), "int4", v, "id"), v);
    for (const v of [3.5, "3", "", true, Number.NaN]) assert.throws(() => sqlserver.encode(int(label), "int4", v, "id"), { name: "TypeError", message: `Parameter "id" is a SQL Server ${label}, which takes a whole number; got ${typeof v === "string" ? JSON.stringify(v) : String(v)}.` });
  }
  // A bigint's own BigInt() refuses a fraction, and every other type binds as before.
  assert.equal(sqlserver.encode(int("bigint"), "int8", 3.5, "id"), 3.5);
});

test("SQL Server: each parameter is bound as the server typed it, and comes back as written", { skip: sqlserverLive, timeout: 120_000 }, async () => {
  const db = await sqlserverDatabase("reylo_sqlserver_params", SCHEMA, { decimalAsString: true });
  try {
    const root = project(db.url);
    const insert = "insert into t (id, flag, big, amount, label, title, raw, uid, day, at, stamp, zoned) output inserted.id values (:id, :flag, :big, :amount, :label, :title, :raw, :uid, :day, :at, :stamp, :zoned)";
    const out = await declarations(root, { "insert.sql": insert });
    assert.equal(
      types(out["insert.sql"]!).params,
      "{ id: number; flag: boolean; big?: number | bigint | string | null; amount?: string | null; label?: string | null; title?: string | null; raw?: Uint8Array | null; uid?: string | null; day?: string | null; at?: string | null; stamp?: string | null; zoned?: string | null }",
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
  } finally {
    await db.drop();
  }
});

test("SQL Server: a batch is typed by its result statement, with its own variables, and an exec by its procedure's first result set", { skip: sqlserverLive, timeout: 120_000 }, async () => {
  const db = await sqlserverDatabase("reylo_sqlserver_batches", `${SCHEMA}\nGO\ncreate procedure dbo.flags @min int as select id, flag from t where id >= @min order by id;`, { decimalAsString: true });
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
  const login = `reylo_ado_${process.pid}`;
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
    await db.pool.request().batch(`create login [${login}] with password = N'${password.replaceAll("'", "''")}', check_policy = off; create user [${login}] for login [${login}]; alter role db_owner add member [${login}]`);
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
      assert.deepEqual(types(out["row.sql"]!), { params: "{ id: number }", row: "{ id: number; name: string; nick: string | null }" }, label);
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
    await db.pool.request().batch(`drop user if exists [${login}]; if suser_id(N'${login}') is not null drop login [${login}]`);
    await db.drop();
  }
});
