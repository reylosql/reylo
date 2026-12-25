// node:sqlite hands the rows of Reylo's statements over as arrays, by position, where its statements
// can, and as the objects it builds otherwise (src/drivers-sqlite.ts, `prepare`). Each test holds
// both to what node:sqlite's own objects hold, a statement kept through migrations included.
import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, writeFileSync } from "node:fs";
import { DatabaseSync, type SQLInputValue } from "node:sqlite";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { sqlModule } from "../src/loader.ts";
import { DecodeError } from "../src/values.ts";
import { defineQuery } from "../src/index.ts";
import { closeSessions, driver, handWritten, MODULE } from "./helpers.ts";
import { imported, on, onSync } from "./run.ts";

/** A node:sqlite database whose statements answer `changed` of StatementSync's methods otherwise (undefined: they lack it), and whose reads hand back `rows` of what node:sqlite read. */
function nodeSqliteWith(db: DatabaseSync, changed: Record<string, unknown>, rows = (read: unknown[]) => read) {
  return {
    prepare: (text: string) =>
      new Proxy(db.prepare(text), {
        get(target, key) {
          if (typeof key === "string" && Object.hasOwn(changed, key)) return changed[key];
          if (key === "all") return (...values: SQLInputValue[]) => rows(target.all(...values));
          const value = Reflect.get(target, key, target);
          return typeof value === "function" ? value.bind(target) : value;
        },
      }),
  };
}

/** A SQLite project on `app.db` in a directory of its own, with `setup` run there, the module a build step writes for a statement, imported, and each way of reading. */
function sqliteProject(prefix: string, setup: string) {
  const root = mkdtempSync(join(tmpdir(), prefix));
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, ".env"), "DATABASE_URL=file:./app.db\n");
  const db = new DatabaseSync(join(root, "app.db"));
  db.exec(setup);
  const built = async (name: string, sql: string) => {
    writeFileSync(join(root, `${name}.sql`), sql);
    const { code } = await sqlModule(join(root, `${name}.sql`), sql);
    writeFileSync(join(root, `${name}.mjs`), code.replace(`from "reylo/module"`, `from ${JSON.stringify(MODULE)}`));
    return await imported(join(root, `${name}.mjs`));
  };
  const clients: Record<string, Pick<DatabaseSync, "prepare">> = { "node:sqlite": db, "without setReturnArrays()": nodeSqliteWith(db, { setReturnArrays: undefined }) };
  return { db, built, clients, file: join(root, "app.db") };
}

test("sqlite: a migration between reads of a statement on node:sqlite is read on the next: a module's rows hold the columns its type declares, each under its own name, and those of a query defined by hand what node:sqlite's own hold", async () => {
  const { db, built, clients, file } = sqliteProject("reylo-rows-drift-", "create table items (id integer primary key, name text, price real); insert into items values (1, 'a', 1.5), (2, null, 2.5)");
  const other = new (driver("better-sqlite3"))(file);
  try {
    const items = await built("items", "select * from items order by id");
    // At most one row, which a client that doesn't count a statement's compilations reads as an object; the last of its columns named `id` is the one a row keeps.
    const first = await built("first", "select b.*, a.* from items a join (select -1 as id) b where a.id = 1");
    // The same statement defined by hand, sent as the module sends it, so that they share one of node:sqlite's.
    const untyped = defineQuery({ dialect: "sqlite", ...handWritten(items.sql, "sqlite"), cardinality: "many", source: items.source, sqlcommenter: true } as never) as any;
    const same = [{ id: 1, name: "a", price: 1.5 }, { id: 2, name: null, price: 2.5 }];
    const migrations: [string, unknown[]][] = [
      ["", same],
      ["alter table items add column qty integer default 7", same],
      // A declared column whose name is gone, beside one the type doesn't know: which one it became nothing says.
      ["alter table items rename column name to label", same.map((row) => ({ ...row, name: undefined }))],
      // As many columns as declared, one of them of another name: still another column.
      ["alter table items drop column qty", same.map((row) => ({ ...row, name: undefined }))],
      ["alter table items rename column label to name", same],
      ["create table moved (id integer primary key, price real, name text); insert into moved select id, price, name from items; drop table items; alter table moved rename to items", same],
    ];
    const own = db.prepare(items.sql);
    clients["without stat()"] = nodeSqliteWith(db, { stat: undefined });
    for (const [migration, expected] of migrations) {
      db.exec(migration);
      // Another connection's statements, kept from before the migration.
      for (let i = 0; i < 2; i++) {
        assert.deepEqual(on(other).run(items), expected, `better-sqlite3, after ${JSON.stringify(migration)}`);
        assert.deepEqual(on(other).run(first), expected[0], `better-sqlite3, after ${JSON.stringify(migration)}`);
      }
      for (const [name, client] of Object.entries(clients)) {
        for (let i = 0; i < 2; i++) {
          const where = `${name}, after ${JSON.stringify(migration)}`;
          assert.deepEqual(on(client).run(items), expected, where);
          assert.deepEqual(on(client).run(first), expected[0], where);
          const want = (own.all() as Record<string, unknown>[]).map((row) => ({ ...row })), got = on(client).run(untyped) as Record<string, unknown>[];
          assert.deepEqual(got, want, where);
          assert.deepEqual(Object.keys(got[0]!), Object.keys(want[0]!), where);
        }
      }
    }
  } finally {
    other.close();
    db.close();
    await closeSessions();
  }
});

test("sqlite: node:sqlite's reads of many rows and of few hold the same values in the same rows", async () => {
  const setup = "create table big (id integer primary key, name text not null, price real, flag boolean not null, data blob); with recursive n(k) as (select 1 union all select k + 1 from n where k < 200) insert into big select k, 'item ' || k, case when k % 3 > 0 then k * 0.25 end, k % 2, case when k % 4 = 0 then zeroblob(k % 7) end from n";
  const { db, built, clients } = sqliteProject("reylo-rows-reads-", setup);
  try {
    const big = await built("big", "select id, name, price, flag, data, json_object('id', id, 'on', json(case when flag then 'true' else 'false' end)) as doc from big where id <= :n::int order by id");
    const expected = (n: number) =>
      (db.prepare("select id, name, price, flag, data from big where id <= ? order by id").all(n) as Record<string, any>[]).map((r) => ({ id: r.id, name: r.name, price: r.price, flag: r.flag === 1, data: r.data, doc: { id: r.id, on: r.flag === 1 } }));
    const sizes = [100, 1, 2, 0, 3, 1, 50, 1, 1, 1, 1, 1, 1, 64, 2, 200, 0];
    for (const [name, client] of Object.entries(clients)) {
      for (const n of sizes) {
        const got = onSync(client).run(big, { n }) as Record<string, unknown>[];
        assert.deepEqual(got, expected(n), `${name}, ${n} rows`);
        for (const row of got) if (row.data !== null) assert.ok(row.data instanceof Uint8Array, name);
      }
    }
    const one = await built("one", "select id, name, price, flag, data from big where id = :n::int");
    for (const [name, client] of Object.entries(clients)) {
      for (const n of [1, 2, 3, 4, 5, 6]) {
        const { doc: _, ...row } = expected(n).at(-1)!;
        assert.deepEqual(on(client).run(one, { n }), row, name);
      }
    }
  } finally {
    db.close();
    await closeSessions();
  }
});

test("sqlite: node:sqlite's rows read by position keep the last column of each name at the first's place, a column named __proto__ as their own, refuse what its objects refuse, and run a write once", async () => {
  const setup = "create table t (flag boolean, n integer, big integer); insert into t values (2, 1, 9007199254740993); create table log (id integer primary key, at text not null)";
  const { db, built, clients } = sqliteProject("reylo-rows-shapes-", setup);
  try {
    // The first `b` is a truth value holding 2, which Reylo refuses where a row keeps it: the row keeps the second.
    const shadowed = await built("shadowed", `select flag as b, n as b, n as "__proto__", n as c from t`);
    const huge = await built("huge", "select big from t");
    const write = await built("write", "insert into log (at) values (:at) returning id, at");
    let written = 0;
    let refused: Error | undefined;
    for (const [name, client] of Object.entries(clients)) {
      for (let i = 0; i < 2; i++) {
        const [row] = onSync(client).run(shadowed) as Record<string, unknown>[];
        assert.deepEqual(Object.keys(row!), ["b", "__proto__", "c"], name);
        assert.equal(row!.b, 1, name);
        assert.equal(Object.getOwnPropertyDescriptor(row, "__proto__")?.value, 1, name);
        assert.equal(Object.getPrototypeOf(row), Object.prototype, name);
        assert.throws(
          () => on(client).run(huge),
          (e: Error) => {
            refused ??= e;
            return e instanceof DecodeError && /: Column "big" holds 9007199254740993, /.test(e.message) && e.message === refused.message;
          },
          name,
        );
        const at = `${name} ${i}`;
        assert.deepEqual(on(client).run(write, { at }), { id: ++written, at }, name);
        assert.equal((db.prepare("select count(*) as n from log").get() as { n: number }).n, written, name);
      }
    }
  } finally {
    db.close();
    await closeSessions();
  }
});

test("sqlite: a node:sqlite row as wide as its statement's columns were before a schema change compiled it again, as some Nodes read one, gives each value it holds under its own column's name", async () => {
  const { db, built } = sqliteProject("reylo-rows-width-", "create table items (id integer primary key, name text, price real); insert into items values (1, 'a', 1.5)");
  try {
    const items = await built("items", "select * from items order by id");
    // Node 24 before 24.20, 25, and 26 before 26.6 count the columns before the read that compiles the statement again: a row one narrower, as after a column was added, and one wider, its last value past the columns, as after one was dropped.
    const narrower = nodeSqliteWith(db, {}, (read) => read.map((row) => (row as unknown[]).slice(0, -1)));
    const wider = nodeSqliteWith(db, {}, (read) => read.map((row) => [...(row as unknown[]), null]));
    assert.deepEqual(on(wider).run(items), [{ id: 1, name: "a", price: 1.5 }]);
    db.exec("alter table items add column qty integer default 7");
    assert.deepEqual(on(narrower).run(items), [{ id: 1, name: "a", price: 1.5 }]);
  } finally {
    db.close();
    await closeSessions();
  }
});

test("sqlite: node:sqlite's columns() is called once for each time a statement is compiled where the statement counts them, and never for one row where it doesn't", async () => {
  const { db, built } = sqliteProject("reylo-rows-names-", "create table items (id integer primary key, name text, price real); insert into items values (1, 'a', 1.5)");
  try {
    const items = await built("items", "select * from items order by id"), first = await built("first", "select * from items where id = 1");
    const row = { id: 1, name: "a", price: 1.5 };
    let calls = 0, compiled = 0;
    const columns = () => (calls++, db.prepare("select * from items").columns());
    // Node counts them from 26.8.
    const counts = nodeSqliteWith(db, typeof (db.prepare("select 1") as { stat?: unknown }).stat === "function" ? { columns } : { columns, stat: () => compiled });
    const reads = (client: typeof counts, query: typeof items, expected: unknown) => {
      calls = 0;
      for (let i = 0; i < 5; i++) assert.deepEqual(on(client).run(query), expected);
      return calls;
    };
    assert.equal(reads(counts, items, [row]), 1);
    assert.equal(reads(counts, items, [row]), 0);
    assert.equal(reads(counts, first, row), 1);
    assert.equal(reads(nodeSqliteWith(db, { columns, stat: undefined }), first, row), 0);
    db.exec("create table moved (price real, name text, id integer primary key); insert into moved select price, name, id from items; drop table items; alter table moved rename to items");
    compiled++;
    assert.equal(reads(counts, items, [row]), 1);
    assert.equal(reads(counts, first, row), 1);
  } finally {
    db.close();
    await closeSessions();
  }
});

test("sqlite: a column a migration renamed is undefined in the row, where its old name is also a property every object inherits", async () => {
  const { db, built, file } = sqliteProject("reylo-rows-inherited-", "create table items (id integer primary key, constructor text); insert into items values (1, 'a')");
  const other = new (driver("better-sqlite3"))(file);
  try {
    const first = await built("first", "select * from items where id = 1");
    const clients = { "node:sqlite": db, "without stat()": nodeSqliteWith(db, { stat: undefined }), "better-sqlite3": other };
    for (const [name, client] of Object.entries(clients)) assert.deepEqual(on(client).run(first), { id: 1, constructor: "a" }, name);
    db.exec("alter table items rename column constructor to manufacturer");
    for (const [name, client] of Object.entries(clients)) assert.deepEqual(on(client).run(first), { id: 1, constructor: undefined }, name);
  } finally {
    other.close();
    db.close();
    await closeSessions();
  }
});

test("sqlite: a read whose object some Nodes can't name after a column was dropped is run again, and a write is not", async () => {
  const { db, built } = sqliteProject("reylo-rows-unnamed-", "create table items (id integer primary key, name text); insert into items values (1, 'a')");
  try {
    let thrown = 0;
    // Node 22, 24 before 24.20, 25, and 26 before 26.6.
    const unnamed = nodeSqliteWith(db, { stat: undefined }, (read) => {
      if (thrown++) return read;
      throw new Error("Cannot get name of column 2");
    });
    assert.deepEqual(on(unnamed).run(await built("first", "select * from items where id = 1")), { id: 1, name: "a" });
    assert.equal(thrown, 2);
    const add = await built("add", "insert into items (name) values ('b') returning *");
    thrown = 0;
    assert.throws(() => on(unnamed).run(add), /Cannot get name of column 2/);
    assert.equal((db.prepare("select count(*) as n from items").get() as { n: number }).n, 2);
  } finally {
    db.close();
    await closeSessions();
  }
});

test("sqlite: a structured parameter's date, time and UUID reach the statement as the text they are, read or inserted", async () => {
  const { db, built, clients } = sqliteProject("reylo-rows-dates-", "create table events (id integer primary key, at timestamptz not null, day date not null, uid uuid not null)");
  try {
    const add = await built("add", "insert into events (at, day, uid) select r.at, r.day, r.uid from :rows::rows(at timestamptz not null, day date not null, uid uuid not null) as r");
    const find = await built("find", "select e.id from events e join :days::rows(day date not null) as d on d.day = e.day");
    const precise = await built("precise", "select r.at from :rows::rows(at timestamp(3) not null, uid uuid(16)) as r where r.at = :at::timestamp(3)");
    // Right after the table, a member takes what its column stores, Unix time among it.
    const insert = await built("insert", "insert into events :rows::rows(at timestamptz not null, day date not null, uid uuid not null)");
    const row = { at: "2026-10-12T10:00:00Z", day: "2026-10-12", uid: "019a0b1c-2d3e-7f40-8a9b-acbdcedfe0f1" };
    for (const client of Object.values(clients)) {
      db.exec("delete from events");
      await on(client).run(add, { rows: [row] });
      assert.deepEqual({ ...db.prepare("select at, day, uid from events").get() }, row);
      assert.equal((await on(client).run(find, { days: [{ day: "2026-10-12" }] })).length, 1);
      assert.equal((await on(client).run(precise, { rows: [{ at: "2026-10-12T10:00:00.123Z", uid: row.uid }], at: "2026-10-12T10:00:00.123Z" })).length, 1);
      db.exec("delete from events");
      await on(client).run(insert, { rows: [{ ...row, at: 1760263200 }] });
      assert.deepEqual({ ...db.prepare("select at, day, uid from events").get() }, { ...row, at: 1760263200 });
    }
  } finally {
    db.close();
    await closeSessions();
  }
});
