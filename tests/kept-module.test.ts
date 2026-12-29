import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, writeFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Session } from "../src/analyze.ts";
import { sqlModule } from "../src/loader.ts";

function project() {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "reylo-kept-")));
  writeFileSync(join(root, "package.json"), `{ "type": "module" }`);
  const run = (sql: string) => {
    const db = new DatabaseSync(join(root, "app.db"));
    db.exec(sql);
    db.close();
  };
  run("create table users (id integer primary key, name text not null) strict");
  mkdirSync(join(root, "queries"));
  const path = join(root, "queries", "user.sql");
  writeFileSync(path, "select id, name from users where id = :id");
  const env = { DATABASE_URL: "file:./app.db" };
  return { root, run, path, env, build: async () => (await sqlModule(path, readFileSync(path, "utf8"), env)).code };
}

test("a module is kept until what it is written from changes", async (t) => {
  const { root, run, path, env, build } = project();
  const emit = t.mock.method(Session.prototype, "emit").mock;
  // The module, and whether the engine wrote it anew.
  const built = async () => {
    const before = emit.callCount();
    const code = await build();
    return { code, anew: emit.callCount() > before };
  };
  const { code } = await built();
  assert.deepEqual(await built(), { code, anew: false });

  const modules = join(root, "reylo", ".cache", "modules");
  const [name, ...others] = readdirSync(modules);
  assert.deepEqual(others, []);
  const file = join(modules, name!);
  const kept = JSON.parse(readFileSync(file, "utf8"));
  for (const damaged of ["", "{", "null", "{}", JSON.stringify({ ...kept, code: `${kept.code} ` }), JSON.stringify({ ...kept, libraries: [null] })]) {
    writeFileSync(file, damaged);
    assert.deepEqual(await built(), { code, anew: true }, damaged);
    assert.deepEqual(await built(), { code, anew: false }, damaged);
  }

  writeFileSync(path, "select name from users where id = :id");
  assert.equal((await built()).anew, true);
  run("drop table users; create table users (id integer primary key, name text) strict");
  await (await Session.for(join(root, "queries"), env)).recheck();
  assert.equal((await built()).anew, true);
  writeFileSync(join(root, ".reylo.yaml"), "sqlcommenter: false\n");
  assert.equal((await built()).anew, true);
  assert.equal((await built()).anew, false);
});

test("a relative REYLO_CONFIG names the file of the working directory at each build", async () => {
  const { root, path } = project();
  mkdirSync(join(root, "plain"));
  writeFileSync(join(root, "named.yaml"), "direct_url: file:./app.db\n");
  writeFileSync(join(root, "plain", "named.yaml"), "direct_url: file:../app.db\nsqlcommenter: false\n");
  const env = { REYLO_CONFIG: "named.yaml" }, cwd = process.cwd();
  const build = async (from: string) => {
    process.chdir(from);
    return (await sqlModule(path, readFileSync(path, "utf8"), env)).code;
  };
  try {
    const first = await build(root);
    assert.notEqual(await build(join(root, "plain")), first);
    assert.equal(await build(root), first);
  } finally {
    process.chdir(cwd);
  }
});

test("a file that decides a directory's project is read by the next build there", async () => {
  const { root, build } = project();
  assert.match(await build(), /queries\/user\.sql/);
  // A project file of the directory's own makes it the project, whose files are named from it.
  writeFileSync(join(root, "queries", ".reylo.yaml"), "direct_url: file:${DB_FILE}\n");
  await assert.rejects(build(), /DB_FILE/);
  writeFileSync(join(root, "queries", ".env"), "DB_FILE=../app.db\n");
  const own = await build();
  assert.match(own, /user\.sql/);
  assert.doesNotMatch(own, /queries\/user\.sql/);
  writeFileSync(join(root, "queries", ".env"), "");
  await assert.rejects(build(), /DB_FILE/);
});
