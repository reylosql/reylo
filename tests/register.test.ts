import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, realpathSync, symlinkSync, writeFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const REGISTER = join(import.meta.dirname, "..", "src", "register.ts");
// A child's environment is PATH alone, and REYLO_ENGINE_PATH where it names the engine, as on CI; without it, the child takes this checkout's cargo build.
const ENV = { PATH: process.env.PATH, ...(process.env.REYLO_ENGINE_PATH ? { REYLO_ENGINE_PATH: process.env.REYLO_ENGINE_PATH } : {}) };

function project() {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "reylo-register-")));
  writeFileSync(join(root, "package.json"), `{ "type": "module" }`);
  // The module a `.sql` file becomes imports reylo, as a lab reaches it: through a link to this repository.
  mkdirSync(join(root, "node_modules"));
  symlinkSync(join(import.meta.dirname, ".."), join(root, "node_modules", "reylo"));
  const db = new DatabaseSync(join(root, "app.db"));
  db.exec("create table users (id integer primary key, name text not null); insert into users (name) values ('ada')");
  db.close();
  writeFileSync(join(root, "user.sql"), "select id, name from users where id = :id");
  return root;
}

test("a program run under the reylo/register preload prints nothing on stderr", () => {
  const root = project();
  writeFileSync(join(root, "main.ts"), `import { DatabaseSync } from "node:sqlite";\nimport { reylo } from "reylo/adapters/node-sqlite";\nimport user from "./user.sql";\nconsole.log(JSON.stringify(reylo(new DatabaseSync("app.db")).run(user, { id: 1 })));\n`);
  // The engine is the preload's worker's child, whose stderr is the program's own.
  const r = spawnSync(process.execPath, ["--import", pathToFileURL(REGISTER).href, "main.ts"], { cwd: root, encoding: "utf8", env: { ...ENV, DATABASE_URL: "file:./app.db" } });
  assert.equal(r.status, 0, r.stderr);
  assert.equal(r.stdout, `{"id":1,"name":"ada"}\n`);
  assert.equal(r.stderr, "");
});

test("the preload rechecks REYLO_REQUIRE_LIVE after the worker starts", () => {
  const root = project();
  const run = (source: string, env: NodeJS.ProcessEnv) => {
    writeFileSync(join(root, "main.ts"), source);
    return spawnSync(process.execPath, ["--import", pathToFileURL(REGISTER).href, "main.ts"], { cwd: root, encoding: "utf8", env });
  };
  const seed = run('await import("./user.sql");', { ...ENV, DATABASE_URL: "file:./app.db" });
  assert.equal(seed.status, 0, seed.stderr);
  writeFileSync(join(root, "again.sql"), "select id, name from users where id = :id");
  const strict = run('await import("./user.sql"); process.env.REYLO_REQUIRE_LIVE = "1"; await import("./again.sql");', ENV);
  assert.equal(strict.status, 1, strict.stderr);
  assert.match(strict.stderr, /again\.sql: REYLO_REQUIRE_LIVE=1: No database URL/);
});

test("CommonJS loads under the preload as it does without it, beside an asynchronous hook too", () => {
  const root = project();
  mkdirSync(join(root, "node_modules", "package"));
  writeFileSync(join(root, "node_modules", "package", "index.js"), `const { inspect } = require("node:util");\nexports.cached = inspect(require.cache[__filename] === module);\n`);
  writeFileSync(join(root, "user.cjs"), `exports.user = typeof require("./user.sql").default;\n`);
  writeFileSync(join(root, "main.mjs"), `import { cached } from "package";\nimport { user } from "./user.cjs";\nconsole.log(cached, user);\n`);
  // tsx registers its hooks this way on the releases src/register.ts names, where Node takes CommonJS from its own loader.
  writeFileSync(join(root, "hooks.mjs"), `import { register } from "node:module";\nregister("data:text/javascript,export const load = (url, context, next) => next(url, context)");\n`);
  for (const beside of [[], ["--import", "./hooks.mjs"]]) {
    const r = spawnSync(process.execPath, [...beside, "--import", pathToFileURL(REGISTER).href, "main.mjs"], { cwd: root, encoding: "utf8", env: { ...ENV, DATABASE_URL: "file:./app.db" } });
    assert.equal(r.stdout, "true object\n", r.stderr);
  }
});
