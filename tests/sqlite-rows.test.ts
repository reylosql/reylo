// node:sqlite reads the rows of Reylo's statements as arrays, by position, where that costs less
// than the objects it builds otherwise (src/decode-sqlite.ts, `Arrays`). Each test holds those rows
// to what node:sqlite's own objects hold, on every way a node:sqlite database's statements may read:
// its own; counting their compilations as Node 26.8 and later do, by a count each test moves where
// SQLite would; without that count, as on Node 24; and with no way to read arrays, or to name their
// columns, as a wrapper around one may have.
import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, writeFileSync } from "node:fs";
import { DatabaseSync, type SQLInputValue, type StatementSync } from "node:sqlite";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { sqlModule } from "../src/loader.ts";
import { DecodeError } from "../src/values.ts";
import { defineQuery } from "../src/index.ts";
import { closeSessions, handWritten, MODULE } from "./helpers.ts";

/**
 * A node:sqlite database whose statements answer `changed` of StatementSync's methods otherwise
 * (undefined: they lack it), whose reads hand back `rows` of what node:sqlite read, and that records
 * the form, arrays or objects, of each read, in order, and counts its statements' columns() calls.
 */
function nodeSqliteWith(db: DatabaseSync, changed: Record<string, unknown>, rows = (read: unknown[]) => read) {
  const client = { forms: [] as ("arrays" | "objects")[], columnsCalls: 0, prepare };
  function prepare(text: string) {
    const st = db.prepare(text);
    let arrays = false;
    return new Proxy(st, {
      get(target, key) {
        if (typeof key === "string" && Object.hasOwn(changed, key)) return changed[key];
        if (key === "setReturnArrays") return (on: boolean) => target.setReturnArrays((arrays = on));
        if (key === "columns")
          return () => {
            client.columnsCalls++;
            return target.columns();
          };
        if (key === "all")
          return (...values: SQLInputValue[]) => {
            client.forms.push(arrays ? "arrays" : "objects");
            return rows(target.all(...values));
          };
        const value = Reflect.get(target, key, target);
        return typeof value === "function" ? value.bind(target) : value;
      },
    });
  }
  return client;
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
    return (await import(pathToFileURL(join(root, `${name}.mjs`)).href)).default;
  };
  const compiled = { count: 0 };
  const clients = {
    "node:sqlite": db,
    "counting its compilations": nodeSqliteWith(db, { stat: (counter: string) => (counter === "reprepare" ? compiled.count : 0) }),
    "without stat()": nodeSqliteWith(db, { stat: undefined }),
    "without setReturnArrays()": nodeSqliteWith(db, { setReturnArrays: undefined }),
    "without columns()": nodeSqliteWith(db, { columns: undefined }),
  };
  return { db, built, clients, compiled };
}

test("sqlite: a migration between reads of a module on node:sqlite is read on the next, under the names node:sqlite gives, by a generated module and by queries defined by hand on its text", async () => {
  const { db, built, clients, compiled } = sqliteProject("reylo-rows-drift-", "create table items (id integer primary key, name text, price real); insert into items values (1, 'a', 1.5), (2, null, 2.5)");
  try {
    const items = await built("items", "select * from items order by id");
    // The same statement defined by hand, sent as the module sends it (its comment names its file): with columns of its own, which read the id as text and share Reylo's statement with the module's, and with none.
    const byHand = { dialect: "sqlite", ...handWritten(items.sql, "sqlite"), cardinality: "many", source: items.source, sqlcommenter: true };
    const asText = defineQuery({ ...byHand, columns: [["id", "text"], ["name", "text"], ["price", "float"]] } as never) as any;
    const untyped = defineQuery(byHand as never) as any;
    // node:sqlite's own rows, its integers read as BigInts as Reylo's statement reads them: a column a
    // query declares, by name, read by that column's kind (the id a number, or its text), and one it
    // doesn't as read. A query that declares no columns reads every integer as a number.
    const as = (declared: Record<string, (v: bigint) => unknown> | undefined, rows: unknown[]) => {
      const value = (name: string, v: unknown) => {
        if (typeof v !== "bigint") return v;
        if (declared === undefined) return Number(v);
        return declared[name] === undefined ? v : declared[name](v);
      };
      return (rows as Record<string, unknown>[]).map((row) => Object.fromEntries(Object.entries(row).map(([name, v]) => [name, value(name, v)])));
    };
    const queries = new Map<any, Record<string, (v: bigint) => unknown> | undefined>([
      [items, { id: Number }],
      [asText, { id: String }],
      [untyped, undefined],
    ]);
    // Each Reylo statement's rows are held to those of node:sqlite's own statement, kept beside it (one per client, and per statement: the queries that declare columns share Reylo's) and read just before it. After a schema change, that read is as wide as node:sqlite reads on this runtime: on Node 24 before 24.20, 25, and 26 before 26.6, as wide as the statement was.
    const own = new Map<string, StatementSync>();
    const ownRead = (key: string) => {
      let st = own.get(key);
      if (st === undefined) {
        own.set(key, (st = db.prepare(items.sql)));
        st.setReadBigInts(true);
      }
      return st.all();
    };
    const outcome = <T>(f: () => T): T | Error => {
      try {
        return f();
      } catch (e) {
        return e as Error;
      }
    };
    const migrations = [
      "",
      "alter table items add column qty integer default 7",
      "alter table items rename column name to label",
      "alter table items drop column qty",
      "alter table items rename column label to name",
      "pragma full_column_names = on; pragma short_column_names = off",
      "pragma full_column_names = off; pragma short_column_names = on",
      "create table moved (id integer primary key, price real, name text); insert into moved select id, price, name from items; drop table items; alter table moved rename to items",
    ];
    for (const migration of migrations) {
      db.exec(migration);
      // Each migration compiles every statement on the database again at its next read.
      if (migration) compiled.count++;
      for (const [name, client] of Object.entries(clients)) {
        for (const [query, declared] of queries) {
          const key = `${name} ${query === untyped ? "untyped" : "typed"}`;
          for (let i = 0; i < 2; i++) {
            const where = `${name}, after ${JSON.stringify(migration)}`;
            const want = outcome(() => as(declared, ownRead(key)));
            const got = outcome(() => query.runSync(client) as Record<string, unknown>[]);
            if (want instanceof Error) {
              // Where node:sqlite's count of the columns is the statement's before a column was dropped, its objects throw: Reylo's statement throws the same where it read objects, and holds the columns the statement has now where it read arrays.
              if (got instanceof Error) assert.equal(got.message, want.message, where);
              else assert.deepEqual(got, as(declared, ownRead(key)), where);
              continue;
            }
            if (got instanceof Error) throw got;
            assert.deepEqual(got, want, where);
            assert.deepEqual(Object.keys(got[0]!), Object.keys(want[0]!), where);
          }
        }
      }
    }
    // A statement that counts its compilations reads its names once per compilation: two statements (the queries that declare columns share one), each compiled once and again after each migration.
    assert.equal(clients["counting its compilations"].columnsCalls, 2 * migrations.length);
  } finally {
    db.close();
    await closeSessions();
  }
});

test("sqlite: node:sqlite's reads of many rows and of few hold the same values in the same rows, read as arrays where a statement's reads may be large", async () => {
  const setup = "create table big (id integer primary key, name text not null, price real, flag boolean not null, data blob); with recursive n(k) as (select 1 union all select k + 1 from n where k < 200) insert into big select k, 'item ' || k, case when k % 3 > 0 then k * 0.25 end, k % 2, case when k % 4 = 0 then zeroblob(k % 7) end from n";
  const { db, built, clients } = sqliteProject("reylo-rows-reads-", setup);
  try {
    const big = await built("big", "select id, name, price, flag, data, json_object('id', id, 'on', json(case when flag then 'true' else 'false' end)) as doc from big where id <= :n::int order by id");
    const expected = (n: number) =>
      (db.prepare("select id, name, price, flag, data from big where id <= ? order by id").all(n) as Record<string, any>[]).map((r) => ({ id: r.id, name: r.name, price: r.price, flag: r.flag === 1, data: r.data, doc: { id: r.id, on: r.flag === 1 } }));
    const sizes = [100, 1, 2, 0, 3, 1, 50, 1, 1, 1, 1, 1, 1, 64, 2, 200, 0];
    for (const [name, client] of Object.entries(clients)) {
      for (const n of sizes) {
        const got = big.runSync(client, { n }) as Record<string, unknown>[];
        assert.deepEqual(got, expected(n), `${name}, ${n} rows`);
        for (const row of got) if (row.data !== null) assert.ok(row.data instanceof Uint8Array, name);
      }
    }
    // Without a count of compilations, a query that may return many rows reads arrays from its first read, and objects from the fifth short read in a row until a read of 16 rows or more, after which arrays again.
    const A = "arrays";
    const O = "objects";
    assert.deepEqual(clients["without stat()"].forms, [A, A, A, A, A, O, O, A, A, A, A, O, O, O, A, A, A]);
    assert.deepEqual(clients["counting its compilations"].forms, sizes.map(() => A));
    assert.deepEqual(clients["without setReturnArrays()"].forms, sizes.map(() => O));
    assert.deepEqual(clients["without columns()"].forms, sizes.map(() => O));
    // A query that returns one row at most reads objects from its first read, which pay no columns() call, where its statement doesn't count its compilations.
    const one = await built("one", "select id, name, price, flag, data from big where id = :n::int");
    for (const [name, client] of Object.entries(clients)) {
      const before = client === db ? 0 : (client as { forms: string[] }).forms.length;
      for (const n of [1, 2, 3, 4, 5, 6]) {
        const { doc: _, ...row } = expected(n).at(-1)!;
        assert.deepEqual(one.runSync(client, { n }), row, name);
      }
      if (client !== db) assert.deepEqual((client as { forms: string[] }).forms.slice(before), Array(6).fill(name === "counting its compilations" ? A : O), name);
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
        const [row] = shadowed.runSync(client) as Record<string, unknown>[];
        assert.deepEqual(Object.keys(row!), ["b", "__proto__", "c"], name);
        assert.equal(row!.b, 1, name);
        assert.equal(Object.getOwnPropertyDescriptor(row, "__proto__")?.value, 1, name);
        assert.equal(Object.getPrototypeOf(row), Object.prototype, name);
        assert.throws(
          () => huge.runSync(client),
          (e: Error) => {
            refused ??= e;
            return e instanceof DecodeError && /: Column "big" holds 9007199254740993, /.test(e.message) && e.message === refused.message;
          },
          name,
        );
        const at = `${name} ${i}`;
        assert.deepEqual(write.runSync(client, { at }), { id: ++written, at }, name);
        assert.equal((db.prepare("select count(*) as n from log").get() as { n: number }).n, written, name);
      }
    }
  } finally {
    db.close();
    await closeSessions();
  }
});

test("sqlite: a node:sqlite row as wide as its statement's columns were before a schema change compiled it again, as some Nodes read one, holds the first of its columns now, under their names", async () => {
  const { db, built } = sqliteProject("reylo-rows-width-", "create table items (id integer primary key, name text, price real); insert into items values (1, 'a', 1.5)");
  try {
    const items = await built("items", "select id, name, price from items order by id");
    // Node 24 before 24.20, 25, and 26 before 26.6 count the columns before the read that compiles the statement again: a row one narrower, as after a column was added, and one wider, its last value past the columns, as after one was dropped.
    const narrower = nodeSqliteWith(db, {}, (read) => read.map((row) => (Array.isArray(row) ? row.slice(0, -1) : row)));
    const wider = nodeSqliteWith(db, {}, (read) => read.map((row) => (Array.isArray(row) ? [...row, null] : row)));
    assert.deepEqual(items.runSync(narrower), [{ id: 1, name: "a" }]);
    assert.deepEqual(narrower.forms, ["arrays"]);
    assert.deepEqual(items.runSync(wider), [{ id: 1, name: "a", price: 1.5 }]);
  } finally {
    db.close();
    await closeSessions();
  }
});
