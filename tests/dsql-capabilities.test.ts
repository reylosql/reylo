// The live check of what Aurora DSQL supports (lab/aurora-dsql/src/replay.ts), on answers made up here.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { type Entry, replay } from "../lab/aurora-dsql/src/replay.ts";
import { driver, pgLive, postgresDatabase } from "./helpers.ts";

const record = JSON.parse(readFileSync(new URL("../engine/migrate/tests/dsql/capabilities.json", import.meta.url), "utf8")) as { statements: Entry[] };

const accepted: Entry = { name: "a", sql: "a", verdict: "accepted" };
const refused: Entry = { name: "r", sql: "r", verdict: "refused", code: "0A000", message: "not supported" };
const setup: Entry = { name: "s", sql: "s", verdict: "setup", code: "40001", message: "conflict" };

/** Replays entries, each statement's answers in turn (an error's code, or null for none), the last one again after. */
async function answered(entries: Entry[], answers: Record<string, (string | null)[]>) {
  const ran: string[] = [];
  const waits: number[] = [];
  const run = async (sql: string) => {
    const codes = answers[sql] ?? [null];
    const code = codes[Math.min(ran.filter((s) => s === sql).length, codes.length - 1)];
    ran.push(sql);
    if (code != null) throw Object.assign(new Error("made up"), code && { code });
  };
  const { ran: completed, checked, changed, unsettled } = await replay(entries, run, async (ms) => waits.push(ms));
  const names = (list: string[]) => list.map((line) => line.split(":")[0]);
  return { completed, checked, changed: names(changed), unsettled: names(unsettled), ran, waits: waits.length };
}

test("answers as recorded change nothing", async () => {
  const { ran, waits, completed, ...report } = await answered([accepted, refused], { r: ["0A000"] });
  assert.deepEqual(report, { checked: 2, changed: [], unsettled: [] });
});

test("a verdict that flips either way is a change", async () => {
  const { ran, waits, completed, ...report } = await answered([accepted, refused], { a: ["0A000"] });
  assert.deepEqual(report, { checked: 2, changed: ["a", "r"], unsettled: [] });
});

test("a lost race is run again, and says nothing of DSQL where it never clears", async () => {
  const cleared = await answered([accepted, refused], { a: ["40001", "40001", null], r: ["40001", "0A000"] });
  assert.deepEqual([cleared.checked, cleared.changed, cleared.unsettled, cleared.waits], [2, [], [], 3]);
  const stuck = await answered([accepted, refused], { a: ["40001"], r: ["40001"] });
  assert.deepEqual([stuck.checked, stuck.changed, stuck.unsettled, stuck.ran.length], [0, [], ["a", "r"], 20]);
});

test("a setup statement is run and never compared", async () => {
  for (const code of [null, "40001", "42P01", "0A000"]) {
    const { checked, changed, unsettled, ran } = await answered([setup, accepted], { s: [code] });
    assert.deepEqual([checked, changed, unsettled, ran.at(-1)], [1, [], [], "a"]);
  }
});

test("another error can't be judged, and a lost connection ends the run", async () => {
  const missing = await answered([accepted, refused], { a: ["42P01"], r: ["42P01"] });
  assert.deepEqual([missing.checked, missing.changed, missing.unsettled], [0, [], ["a", "r"]]);
  for (const code of ["", "ECONNRESET", "08006", "57P01"]) {
    const gone = await answered([accepted, setup, refused], { s: [code], r: ["0A000"] });
    assert.deepEqual([gone.completed, gone.checked, gone.changed, gone.unsettled, gone.ran], [1, 1, [], ["s"], ["a", "s"]]);
  }
});

test("an entry runs after what it needs, and can't be judged where that fails", async () => {
  const needy: Entry = { ...refused, before: ["b1", "b2"] };
  const ready = await answered([needy, accepted], { b1: ["40001", null], r: ["0A000"] });
  assert.deepEqual([ready.checked, ready.changed, ready.unsettled, ready.ran], [2, [], [], ["b1", "b1", "b2", "r", "a"]]);
  // The code recorded for the statement itself says nothing where another one ended in it.
  const unready = await answered([needy, accepted], { b1: ["0A000"] });
  assert.deepEqual([unready.completed, unready.checked, unready.changed, unready.unsettled, unready.ran], [1, 1, [], ["r"], ["b1", "a"]]);
  const gone = await answered([needy, accepted], { b2: ["57P01"] });
  assert.deepEqual([gone.completed, gone.unsettled, gone.ran], [0, ["r"], ["b1", "b2"]]);
});

test("the record replays as itself", async () => {
  const { statements } = record;
  const verdicts = statements.filter((s) => s.verdict === "accepted" || s.verdict === "refused");
  const answers: Record<string, (string | null)[]> = {};
  for (const { before = [], sql, code } of statements) {
    for (const first of before) (answers[first] ??= []).push(null);
    (answers[sql] ??= []).push(code ?? null);
  }
  const { checked, changed, unsettled } = await answered(statements, answers);
  assert.deepEqual([checked, changed, unsettled], [verdicts.length, [], []]);
});

// DSQL takes no more than Postgres does but for its own spellings, so what a cluster accepted fails here
// only where the record leaves out what it stood on, which would leave its verdict unsettled on a new one.
test("each accepted statement finds what it needs, on Postgres", { skip: pgLive }, async () => {
  const db = await postgresDatabase("reylo_dsql_record");
  const client = new (driver("pg").Client)({ connectionString: db.url });
  // Roles are the server's, so these are named for this run; `admin` is the user of a cluster.
  const roles = ["t_role", "t_role2", "t_login"].map((role) => `${role}_${process.pid}`);
  const spelled = (sql: string) =>
    sql.replace(/^(create (?:unique )?index|alter table) async/, "$1").replace(/\b(t_role2?|t_login)\b/g, `$1_${process.pid}`).replace(/\badmin\b/g, "current_user");
  const entries = record.statements
    .filter(({ sql }) => !sql.startsWith("aws "))
    .map(({ name, before = [], sql, verdict }): Entry => {
      const made = verdict === "accepted" || verdict === "setup";
      // What DSQL refused made nothing there, so it makes nothing here.
      return { name, before: before.map(spelled), sql: made ? spelled(sql) : "select 1", verdict: made ? verdict : "setup" };
    });
  try {
    await client.connect();
    const { ran, changed, unsettled } = await replay(entries, (sql) => client.query(sql), async () => {});
    assert.deepEqual([ran, changed, unsettled], [entries.length, [], []]);
  } finally {
    await client.end();
    for (const role of roles) await db.sql.unsafe(`drop owned by ${role}; drop role ${role}`).simple().catch(() => {});
    await db.drop();
  }
});
