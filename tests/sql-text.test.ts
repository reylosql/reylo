import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { readSqlFile, sqlText } from "../src/sql-text.ts";

test("a .sql file is read as UTF-8 or refused, never with a byte replaced, and keeps its byte order mark", () => {
  const dir = mkdtempSync(join(tmpdir(), "reylo-sql-text-"));
  writeFileSync(join(dir, "ok.sql"), "﻿select 'café' as label\n");
  assert.equal(readSqlFile(join(dir, "ok.sql")), "﻿select 'café' as label\n");
  writeFileSync(join(dir, "latin1.sql"), Buffer.from("select 'café' as label\n", "latin1"));
  assert.throws(() => readSqlFile(join(dir, "latin1.sql")), /latin1\.sql is not UTF-8: save it as UTF-8$/);
  assert.throws(() => sqlText(new Uint8Array([0x73, 0xff]), "q.sql"), /^Error: q\.sql is not UTF-8/);
});
