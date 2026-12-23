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

/** SQLSTATEs of a name that isn't found, or is taken: a schema, relation, column, function, or a type or other object. */
const UNREADY = ["3F000", "42P01", "42P07", "42703", "42883", "42704"];

/** Refused before DSQL looks for what they name, which it can't make either, or which is a column renamed since. */
const REFUSED_FIRST = [
  "alter_col_type_using",
  "alter_add_check",
  "alter_validate_check",
  "alter_add_excl",
  "alter_type_add_value",
  "matview_refresh",
  "type_alter_rename",
  "type_drop",
  "function_python",
  "policy_with_check",
  "policy_alter",
  "policy_drop",
  "server_create",
  "foreign_table",
  "truncate",
];

// A statement that finds nothing it needs, or finds its name taken, can't be judged on a new cluster. Postgres
// says so with none, since but for its own spellings DSQL takes no more than Postgres does.
test("each statement finds what it needs, on Postgres", { skip: pgLive }, async () => {
  const db = await postgresDatabase("reylo_dsql_record");
  const client = new (driver("pg").Client)({ connectionString: db.url });
  // Roles are the server's, so these are named for this run; `admin` is the user of a cluster.
  const roles = ["t_role", "t_role2", "t_login"].map((role) => `${role}_${process.pid}`);
  const run = (sql: string): Promise<unknown> =>
    client.query(sql.replace(/^(create (?:unique )?index|alter table) async/, "$1").replace(/\b(t_role2?|t_login)\b/g, `$1_${process.pid}`).replace(/\badmin\b/g, "current_user"));
  const failed: string[] = [];
  const unready: string[] = [];
  try {
    await client.connect();
    for (const { name, before = [], sql, verdict, code } of record.statements) {
      if (verdict === "invalid" || sql.startsWith("aws ")) continue;
      for (const first of before) await run(first);
      // What DSQL refused made nothing there, so it leaves nothing here.
      if (verdict === "refused") await run("begin");
      const now = await run(sql).then(() => undefined, (error) => error.code as string);
      if (verdict === "refused") await run("rollback");
      if (verdict === "accepted" && now) failed.push(`${name}: ${now}`);
      if (verdict !== "refused" || !now || now === code || !UNREADY.includes(now)) continue;
      // Which collations there are is the operating system's to say: Windows has `en_US` for another encoding alone.
      const [, collation] = (now === "42704" && /\bcollate "([^"]+)"/.exec(sql)) || [];
      if (collation && !(await client.query("select 1 from pg_collation c join pg_database d on c.collencoding in (-1, d.encoding) where d.datname = current_database() and c.collname = $1", [collation])).rowCount) continue;
      unready.push(name);
    }
    assert.deepEqual([failed, unready], [[], REFUSED_FIRST]);
  } finally {
    await client.end();
    for (const role of roles) await db.sql.unsafe(`drop owned by ${role}; drop role ${role}`).simple().catch(() => {});
    await db.drop();
  }
});
