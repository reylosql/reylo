import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { withSqlcommenter } from "../src/sqlcommenter.ts";

// The cases other languages' queries are held to as well (go/internal/gen/sqlcommenter.go).
const { cases } = JSON.parse(readFileSync(new URL("./sqlcommenter-cases.json", import.meta.url), "utf8")) as { cases: { why: string; sql: string; file: string; dialect?: string; sent: string }[] };

test("the comment naming a statement's file goes where the database takes it", () => {
  for (const c of cases) assert.equal(withSqlcommenter(c.sql, c.file, c.dialect), c.sent, c.why);
});

test("each form runs on SQLite, its comment ignored and in no column's name", () => {
  const db = new DatabaseSync(":memory:");
  const name = (text: string) => Object.keys(db.prepare(text).get() as object);
  for (const text of ["select 1 as n", "select 1 as n;\n", "select 1 as n -- the one\n", "select 1 as n /* already */\n"]) {
    assert.deepEqual(name(withSqlcommenter(text, "queries/one.sql", "sqlite")), ["n"], text);
  }
  for (const text of ["select 1 + 1", "select 1 + 1;\n", "select 1 +\n  1\n"]) {
    assert.deepEqual(name(withSqlcommenter(text, "queries/one.sql", "sqlite")), name(text), text);
  }
  // What the comment does at the end, and why it is not there.
  assert.deepEqual(name(withSqlcommenter("select 1 + 1", "one.sql")), ["1 + 1 /*file='one.sql'*/"]);
});
