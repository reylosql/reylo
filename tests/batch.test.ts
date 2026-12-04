import { test } from "node:test";
import assert from "node:assert/strict";
import { existsSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { batch, defineSqliteQuery, type BoundQuery } from "../src/index.ts";
import { d1Driver, syncSqliteDriver } from "../src/decode-sqlite.ts";
import { checkNonFinite } from "../src/value-checks.ts";
import { lite } from "./descriptors.ts";
import { DRIVERS } from "./helpers.ts";

const changeEmail = defineSqliteQuery<{ email: string; id: number }, never, "none">({
  sql: "update accounts set email = ? where id = ?",
  params: ["email", "id"],
  cardinality: "none",
  inputs: { email: { type: lite("text"), kind: "text", nullable: false }, id: { type: lite("integer"), kind: "int", nullable: false } },
  source: "change_email.sql",
  drivers: [d1Driver],
});
const endOtherSessions = defineSqliteQuery<{ account_id: number; kept_id: number }, { id: number }, "many">({
  sql: "delete from sessions where account_id = ? and id <> ? returning id",
  params: ["account_id", "kept_id"],
  inputs: { account_id: { type: lite("integer"), kind: "int", nullable: false }, kept_id: { type: lite("integer"), kind: "int", nullable: false } },
  columns: [["id", "int"]],
  source: "end_other_sessions.sql",
  drivers: [d1Driver],
});
const getAccount = defineSqliteQuery<{ id: number }, { id: number; email: string; avatar: Uint8Array | null }, "maybeOne">({
  sql: "select id, email, avatar from accounts where id = ?",
  params: ["id"],
  cardinality: "maybeOne",
  inputs: { id: { type: lite("integer"), kind: "int", nullable: false } },
  columns: [["id", "int"], ["email", "text"], ["avatar", "bytes"]],
  source: "get_account.sql",
  drivers: [d1Driver],
});

/** A D1 database that records each batch's statements and answers each with the result `answer` gives it. */
function fakeD1(answer: (text: string, values: unknown[]) => unknown[]) {
  const batches: [text: string, values: unknown[]][][] = [];
  const db = {
    prepare: (text: string) => ({
      first: async () => null,
      bind: (...values: unknown[]) => ({ text, values, all: async () => ({ results: answer(text, values) }) }),
    }),
    batch: async (statements: { text: string; values: unknown[] }[]) => {
      batches.push(statements.map((s) => [s.text, s.values]));
      return statements.map((s) => ({ results: answer(s.text, s.values), success: true, meta: {} }));
    },
  };
  return { db, batches };
}

test("batch() binds each query as .run() binds it, sends them as one D1 batch, and resolves to each result in its query's shape", async () => {
  const { db, batches } = fakeD1((text) => (text.startsWith("delete") ? [{ id: 11 }, { id: 12 }] : text.startsWith("select") ? [{ id: 1, email: "new@x", avatar: [1, 2] }] : []));
  const [changed, ended, account] = await batch(db, [changeEmail.bind({ email: "new@x", id: 1 }), endOtherSessions.bind({ account_id: 1, kept_id: 10 }), getAccount.bind({ id: 1 })]);
  assert.equal(changed, undefined);
  assert.deepEqual(ended, [{ id: 11 }, { id: 12 }]);
  // D1 hands a BLOB over as an array of numbers, which reads as the bytes, as through .run().
  assert.deepEqual(account, { id: 1, email: "new@x", avatar: new Uint8Array([1, 2]) });
  assert.deepEqual(batches, [
    [
      ["update accounts set email = ? where id = ?", ["new@x", 1]],
      ["delete from sessions where account_id = ? and id <> ? returning id", [1, 10]],
      ["select id, email, avatar from accounts where id = ?", [1]],
    ],
  ]);
  // A batch of bound queries made by map() resolves to an array.
  const accounts = await batch(db, [1, 2].map((id) => getAccount.bind({ id })));
  assert.equal(accounts.length, 2);
  assert.deepEqual(await batch(db, []), []);
  assert.equal(batches.length, 2);
});

test("batch() refuses a value before anything is sent, naming the query's file", async () => {
  const { db, batches } = fakeD1(() => []);
  const touch = defineSqliteQuery<{ seen: number; id: number }, never, "none">({ sql: "update sessions set seen = ? where id = ?", params: ["seen", "id"], cardinality: "none", valueChecks: { nonFinite: checkNonFinite }, source: "touch.sql", drivers: [d1Driver] });
  await assert.rejects(batch(db, [changeEmail.bind({ email: "a@x", id: 1 }), touch.bind({ seen: Infinity, id: 1 })]), /^TypeError: touch\.sql: Parameter "seen" is Infinity, which D1 sends as null/);
  await assert.rejects(batch(db, [changeEmail.bind({ email: "a@x", id: 9007199254740993n as unknown as number })]), /^TypeError: change_email\.sql: Cloudflare D1 binds no BigInt/);
  assert.deepEqual(batches, []);
});

test("batch() reads each result as .run() reads it, and refuses one that doesn't fit the query's cardinality", async () => {
  const { db } = fakeD1(() => [{ id: 1, email: "a@x", avatar: null }, { id: 2, email: "b@x", avatar: null }]);
  await assert.rejects(batch(db, [getAccount.bind({ id: 1 })]), /^Error: get_account\.sql: Expected at most one row, got 2$/);
});

test("batch() takes only bound queries, and refuses a client whose driver runs no batch", async () => {
  const { db } = fakeD1(() => []);
  await assert.rejects(batch(db, [{ query: {}, params: {} } as unknown as BoundQuery<{}, never, "none", "sqlite">]), /^TypeError: batch\(\) takes queries with their parameters bound, as query\.bind\(params\) returns them\.$/);
  const sync = defineSqliteQuery<{}, { n: number }, "one">({ sql: "select 1 as n", params: [], cardinality: "one", drivers: [syncSqliteDriver, d1Driver] });
  const local = new DatabaseSync(":memory:");
  await assert.rejects(batch(local as never, [sync.bind()]), /^TypeError: batch\(\) takes prepare\(sql\) as on Cloudflare D1, whose batch runs the statements as one\. On any other client, run each query with \.run\(\) inside the driver's own transaction\.$/);
  local.close();
});

// The types: each parameter is checked where it is bound, and each result has its query's shape.
async function types(db: Parameters<typeof batch>[0]) {
  const [changed, ended, account] = await batch(db, [changeEmail.bind({ email: "a@x", id: 1 }), endOtherSessions.bind({ account_id: 1, kept_id: 10 }), getAccount.bind({ id: 1 })]);
  const c: void = changed;
  const e: { id: number }[] = ended;
  const a: { id: number; email: string; avatar: Uint8Array | null } | null = account;
  const many: ({ id: number; email: string; avatar: Uint8Array | null } | null)[] = await batch(db, [1, 2].map((id) => getAccount.bind({ id })));
  // @ts-expect-error a parameter of the wrong type
  endOtherSessions.bind({ account_id: "1", kept_id: 10 });
  // @ts-expect-error a parameter left out
  changeEmail.bind({ email: "a@x" });
  return [c, e, a, many];
}
void types;

// Cloudflare D1 as workerd runs it locally, through lab/drivers' wrangler: D1 refuses BEGIN, and a
// batch is its one atomic write.
const skip = !existsSync(join(DRIVERS, "wrangler")) && "lab/drivers has no wrangler installed";

test("batch() on Cloudflare D1 writes every statement or none, and works on a session", { skip, timeout: 120_000 }, async () => {
  const { getPlatformProxy } = createRequire(join(DRIVERS, "package.json"))("wrangler");
  const root = mkdtempSync(join(tmpdir(), "reylo-batch-"));
  writeFileSync(join(root, "wrangler.json"), JSON.stringify({ name: "reylo-batch", compatibility_date: "2026-01-01", d1_databases: [{ binding: "DB", database_name: "reylo-batch", database_id: "00000000-0000-0000-0000-000000000000" }] }));
  const proxy = await getPlatformProxy({ configPath: join(root, "wrangler.json"), persist: false });
  try {
    const db = proxy.env.DB;
    await db.exec("create table accounts (id integer primary key, email text not null unique, avatar blob) strict; create table sessions (id integer primary key, account_id integer not null) strict; insert into accounts values (1, 'a@x', x'0102'), (2, 'b@x', null); insert into sessions values (10, 1), (11, 1), (12, 1);");
    // The second statement fails on the email the first wrote: neither lands.
    await assert.rejects(batch(db, [changeEmail.bind({ email: "new@x", id: 1 }), changeEmail.bind({ email: "new@x", id: 2 })]), /UNIQUE constraint failed: accounts\.email/);
    assert.deepEqual(await getAccount.run(db, { id: 1 }), { id: 1, email: "a@x", avatar: new Uint8Array([1, 2]) });
    const [changed, ended, account] = await batch(db.withSession(), [changeEmail.bind({ email: "new@x", id: 1 }), endOtherSessions.bind({ account_id: 1, kept_id: 10 }), getAccount.bind({ id: 1 })]);
    assert.equal(changed, undefined);
    assert.deepEqual(ended, [{ id: 11 }, { id: 12 }]);
    assert.deepEqual(account, { id: 1, email: "new@x", avatar: new Uint8Array([1, 2]) });
  } finally {
    await proxy.dispose();
    rmSync(root, { recursive: true, force: true });
  }
});
