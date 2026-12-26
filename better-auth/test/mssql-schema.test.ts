// What `npx auth generate` writes for SQL Server, run batch by batch as a file of it is.
import { mkdtemp, readFile, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { organization } from "better-auth/plugins";
import { reylo } from "reylo/adapters/mssql";
import { afterAll, expect, test } from "vitest";
import { targetOf } from "../src/dialect.ts";
import { schemaFile } from "../src/schema.ts";
import { sqlserverPool } from "./shared.ts";

const pools: Awaited<ReturnType<typeof sqlserverPool>>[] = [];
afterAll(() => Promise.all(pools.map((pool) => pool.close())));

test("runs on an empty database, before and after a plugin", { timeout: 60_000 }, async () => {
  const pool = await sqlserverPool("ba_mssql_schema"), fresh = await sqlserverPool("ba_mssql_schema2"), db = reylo(pool), target = targetOf(db);
  pools.push(pool, fresh);
  const run = async (on: typeof pool, sql: string) => {
    for (const batch of sql.split(/^GO$/m)) if (batch.trim()) await on.batch(batch);
  };
  const file = join(await mkdtemp(join(tmpdir(), "ba-mssql-")), "schema.sql");
  const own = 'create table projects (id int primary key, "ownerId" varchar(36) references "user" (id));\nGO\ncreate trigger t on projects after insert as select 1 as n\n';
  await writeFile(file, own);
  const generate = async (auth: object) => {
    const { code, path } = await schemaFile(file, auth, target, db);
    if (code) await writeFile(path, code);
    return code;
  };
  const first = await generate({});
  expect(first.endsWith(`GO\n\n${own}`)).toBe(true);
  await run(pool, first);
  expect(await generate({})).toBe("");
  const second = await generate({ plugins: [organization()] });
  expect(second.startsWith(first)).toBe(true);
  await run(pool, second.slice(first.length));
  expect(await generate({ plugins: [organization()] })).toBe("");
  await run(fresh, await readFile(file, "utf8"));
  // The trigger holds its own statement and no table of Better Auth's.
  const { recordset } = await fresh.query("select object_definition(object_id('t')) as body, object_id('invitation') as made");
  expect(recordset[0].body).not.toContain("invitation");
  expect(recordset[0].made).not.toBeNull();
});
