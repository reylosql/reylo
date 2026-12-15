import { test } from "node:test";
import assert from "node:assert/strict";
import { DatabaseSync } from "node:sqlite";
import { withoutEmptyStatements } from "../src/empty-statements.ts";

// What a Durable Object's storage runs: SQLite's text without the empty statements its exec()
// refuses ("SQL code did not contain a statement"), each checked against workerd's storage.
const CASES: [string, string][] = [
  ["create table t (x);", "create table t (x);"],
  ["create table t (x);\n-- edited after locking\n", "create table t (x);"],
  ["create table t (x); -- trailing", "create table t (x);"],
  ["create table t (x);\n--no space after the dashes", "create table t (x);"],
  ["create table t (x); /* a note */", "create table t (x);"],
  ["create table t (x); /* never closed", "create table t (x);"],
  ["create table t (x);;", "create table t (x);"],
  ["create table t (x);\n-- between\n;\ncreate table v (y);", "create table t (x);\ncreate table v (y);"],
  // A comment in a statement, before it or before its `;`, is part of it, as written.
  ["-- the users\ncreate table t (x);", "-- the users\ncreate table t (x);"],
  ["create table t (x) -- a column\n;", "create table t (x) -- a column\n;"],
  ["create table t (x);\n\n", "create table t (x);"],
  ["select 1", "select 1"],
  // Quotes and brackets hide what looks like a comment or a `;`.
  ["insert into t values ('a;-- b'); -- end", "insert into t values ('a;-- b');"],
  ["insert into t values ('it''s; /* not */'); /* end */", "insert into t values ('it''s; /* not */');"],
  ['create table "a;--" (x); -- end', 'create table "a;--" (x);'],
  ["create table [a;--] (x); -- end", "create table [a;--] (x);"],
  ["create table `a``;--` (x); -- end", "create table `a``;--` (x);"],
  // A trigger's body keeps its own statements' `;`.
  ["create trigger r after insert on t begin\n  insert into u values (1); -- one\nend; -- done", "create trigger r after insert on t begin\n  insert into u values (1); -- one\nend;"],
  // Nothing but comments is nothing to run.
  ["-- nothing yet\n", ""],
  ["/* nothing */ ; -- still nothing", ""],
  // A quote that never closes, which SQLite refuses, is left as written.
  ["select 'open; -- x", "select 'open; -- x"],
];

test("withoutEmptyStatements drops each statement of only spacing and comments, and nothing else", () => {
  for (const [sql, out] of CASES) assert.equal(withoutEmptyStatements(sql), out, JSON.stringify(sql));
});

test("a virtual table's module arguments can contain semicolons and parameter tokens", () => {
  const sql = 'create virtual table "$docs;@part" using fts5(body); create virtual table vocab using fts5vocab($docs;@part, row);';
  const db = new DatabaseSync(":memory:");
  try {
    db.exec(withoutEmptyStatements(sql, "vocab.sql"));
    assert.deepEqual(db.prepare("select * from vocab").all(), []);
    assert.throws(() => withoutEmptyStatements(sql + "select :id", "vocab.sql"), /parameter ':id'/);
  } finally {
    db.close();
  }
});

test("what withoutEmptyStatements leaves runs on SQLite as the text as written does", () => {
  for (const [sql] of CASES) {
    if (sql.includes("'open")) continue;
    const schema = (text: string) => {
      const db = new DatabaseSync(":memory:");
      db.exec("create table u (y)");
      if (!/create table t \(/.test(sql)) db.exec("create table t (x)");
      db.exec(text);
      return db.prepare("select type, name from sqlite_schema order by name").all().map((r) => ({ ...r }));
    };
    assert.deepEqual(schema(withoutEmptyStatements(sql)), schema(sql), JSON.stringify(sql));
  }
});
