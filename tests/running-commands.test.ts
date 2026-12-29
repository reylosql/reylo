// A command of the project file that uses Reylo on its own project: it runs once more inside
// itself and no deeper, told by both readers of the file, src/project.ts and
// engine/native/src/project.rs. Every command here is a script that counts its runs and gives up
// at the eighth, so that one nothing refuses ends too.
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { pathToFileURL } from "node:url";
import { releaseConnections } from "../src/analyze.ts";
import bunPlugin from "../src/bun.ts";
import { engine } from "../src/engine.ts";
import { nativeBinary } from "../src/native.ts";
import { resolveProject } from "../src/project.ts";

const REGISTER = pathToFileURL(join(import.meta.dirname, "..", "src", "register.ts")).href;
const RUNNING = "REYLO_RUNNING_COMMANDS";
// `reylo db push` refuses to run where CI is set.
const ENV = { ...Object.fromEntries(Object.entries(process.env).filter(([name]) => !["DATABASE_URL", "REYLO_CONFIG", RUNNING].includes(name))), CI: "", REYLO: nativeBinary() };

const COUNTED = `import { appendFileSync, existsSync, readFileSync } from "node:fs";
import { execFileSync } from "node:child_process";
appendFileSync(import.meta.filename + ".runs", ".");
if (readFileSync(import.meta.filename + ".runs", "utf8").length > 7) throw new Error("ran without end");
const reylo = (args, cwd) => execFileSync(process.env.REYLO, args, { cwd, stdio: ["ignore", "ignore", "inherit"] });
`;
const TABLE = `import { DatabaseSync } from "node:sqlite";
const db = new DatabaseSync("dev.db");
db.exec("create table if not exists users (id integer primary key, name text not null)");
`;

/** A project of `files`, each script among them counting its runs, whose `node_modules` holds this checkout. */
function project(files: Record<string, string>) {
  // Longer than what a message gives of a command's own error, which a refusal inside it is never cut to.
  const root = realpathSync.native(mkdtempSync(join(tmpdir(), `reylo-running-${"long-".repeat(20)}`)));
  for (const [name, text] of Object.entries({ "package.json": `{ "type": "module" }`, "user.sql": "select id, name from users where id = :id", ...files })) {
    mkdirSync(dirname(join(root, name)), { recursive: true });
    writeFileSync(join(root, name), name.endsWith(".mjs") ? COUNTED + text : text);
  }
  const db = new DatabaseSync(join(root, "app.db"));
  db.exec("create table users (id integer primary key, name text not null)");
  db.close();
  mkdirSync(join(root, "node_modules"));
  symlinkSync(join(import.meta.dirname, ".."), join(root, "node_modules", "reylo"), "junction");
  /** How many times each script has run, from a directory with neither its counts nor a database. */
  const fresh = <T>(run: () => T) => {
    const counts = Object.keys(files).filter((name) => name.endsWith(".mjs")).map((name) => join(root, `${name}.runs`));
    for (const file of [...counts, join(root, "dev.db")]) rmSync(file, { force: true });
    return { result: run(), runs: counts.map((file) => (existsSync(file) ? readFileSync(file, "utf8").length : 0)) };
  };
  const reylo = (args: string[], env = {}) => {
    const { status, stdout, stderr } = spawnSync(nativeBinary(), args, { cwd: root, env: { ...ENV, ...env }, encoding: "utf8" });
    return { status, stdout, stderr };
  };
  return { root, fresh, reylo };
}

let resolutions = 0;
/** The project at `root` as the type check resolves it, its command run again: one's output is kept for as long as its environment is the same. */
const resolve = async (root: string) => {
  const e = await engine("postgres");
  return () => resolveProject(e, root, { ...ENV, RESOLUTION: String(resolutions++) });
};
const refused = (root: string, command: string) => `.reylo.yaml: "direct_url" runs \`${command}\`, which uses Reylo on its own project, ${join(root, ".reylo.yaml")}, and so starts itself again without end. Inside it, pass --url to each reylo command, and run or build no query from a .sql file.`;

test("a direct_url command that always uses Reylo on its project is refused, and says what to change", async () => {
  const { root, fresh, reylo } = project({ ".reylo.yaml": "direct_url: sqlite:$(node db.mjs)\n", "db.mjs": `reylo(["analyze", "user.sql"]);\nconsole.log("dev.db");\n` });
  const resolved = await resolve(root);
  const typeCheck = fresh(resolved);
  assert.equal(typeCheck.result.error, refused(root, "node db.mjs"));
  assert.deepEqual(typeCheck.runs, [2]);
  const binary = fresh(() => reylo(["analyze", "user.sql"]));
  assert.equal(binary.result.stderr, `reylo analyze: ${refused(root, "node db.mjs")}\n`);
  assert.deepEqual(binary.runs, [2]);
  // Inside a Rust build, whose diagnostics Cargo keeps, the command itself is left out.
  const build = fresh(() => reylo(["analyze", "user.sql"], { OUT_DIR: root }));
  assert.equal(build.result.stderr, `reylo analyze: ${refused(root, "node db.mjs").replace("`node db.mjs`,", "a command")}\n`);
});

test("a command that uses Reylo on its project once and then ends by itself runs", async () => {
  const { root, fresh, reylo } = project({
    ".reylo.yaml": "direct_url: sqlite:$(node db.mjs)\n",
    "reylo/schema.sql": "create table users (id integer primary key, name text not null);\n",
    "db.mjs": `if (!existsSync("dev.db")) {\n  appendFileSync("dev.db", "");\n  reylo(["db", "push"]);\n}\nconsole.log("dev.db");\n`,
  });
  const resolved = await resolve(root);
  const typeCheck = fresh(resolved);
  assert.deepEqual([typeCheck.result.error, typeCheck.result.url, typeCheck.runs], [undefined, "sqlite:dev.db", [2]]);
  const binary = fresh(() => reylo(["analyze", "user.sql"]));
  assert.deepEqual([binary.result.status, binary.result.stderr, binary.runs], [0, "", [2]]);
});

test("a command that uses Reylo on another project runs, and two that use each other's are refused", async () => {
  const { root, fresh, reylo } = project({
    ".reylo.yaml": "direct_url: sqlite:$(node db.mjs)\n",
    "db.mjs": `reylo(["analyze", "user.sql"], "other");\nconsole.log("app.db");\n`,
    "other/.reylo.yaml": "direct_url: sqlite:$(node other.mjs)\n",
    "other/package.json": `{ "type": "module" }`,
    "other/user.sql": "select id from users",
    "other/other.mjs": `if (existsSync("back")) reylo(["analyze", "user.sql"], "..");\nconsole.log("../app.db");\n`,
  });
  const resolved = await resolve(root);
  const typeCheck = fresh(resolved);
  assert.deepEqual([typeCheck.result.error, typeCheck.result.url, typeCheck.runs], [undefined, "sqlite:app.db", [1, 1]]);
  const binary = fresh(() => reylo(["analyze", "user.sql"]));
  assert.deepEqual([binary.result.status, binary.result.stderr, binary.runs], [0, "", [1, 1]]);
  writeFileSync(join(root, "other", "back"), "");
  assert.equal(fresh(resolved).result.error, refused(root, "node db.mjs"));
  const endless = fresh(() => reylo(["analyze", "user.sql"]));
  assert.equal(endless.result.stderr, `reylo analyze: ${refused(root, "node db.mjs")}\n`);
  assert.deepEqual(endless.runs, [2, 2]);
});

test("the project that starts itself is the one named, where another's command runs it by the same words", async () => {
  const { root, fresh, reylo } = project({
    ".reylo.yaml": "direct_url: sqlite:$(node db.mjs)\n",
    "db.mjs": `reylo(["analyze", "user.sql"], "other");\nconsole.log("app.db");\n`,
    "other/.reylo.yaml": "direct_url: sqlite:$(node db.mjs)\n",
    "other/package.json": `{ "type": "module" }`,
    "other/user.sql": "select id from users",
    "other/db.mjs": `reylo(["analyze", "user.sql"]);\nconsole.log("../app.db");\n`,
  });
  const said = `.reylo.yaml: "direct_url" runs \`node db.mjs\`, which exited with code 1: reylo analyze: ${refused(join(root, "other"), "node db.mjs")}`;
  const resolved = await resolve(root);
  const typeCheck = fresh(resolved);
  assert.equal(typeCheck.result.error, said);
  const binary = fresh(() => reylo(["analyze", "user.sql"]));
  assert.equal(binary.result.stderr, `reylo analyze: ${said}\n`);
  assert.deepEqual([typeCheck.runs, binary.runs], [[1, 2], [1, 2]]);
});

test("a command that copies its project and uses Reylo there ends", async () => {
  const { root, fresh, reylo } = project({
    ".reylo.yaml": "direct_url: sqlite:$(node db.mjs)\n",
    // Every copy counts its runs where the first does.
    "db.mjs": `const { cpSync, mkdtempSync } = await import("node:fs");\nconst { tmpdir } = await import("node:os");\nconst { join } = await import("node:path");\nconst first = process.env.FIRST ??= process.cwd();\nif (first !== process.cwd()) appendFileSync(join(first, "db.mjs.runs"), ".");\nif (readFileSync(join(first, "db.mjs.runs"), "utf8").length > 7) throw new Error("ran without end");\nconst copy = mkdtempSync(join(tmpdir(), "reylo-running-copy-"));\nfor (const name of [".reylo.yaml", "package.json", "user.sql", "db.mjs"]) cpSync(name, join(copy, name));\ntry { reylo(["analyze", "user.sql"], copy); } finally { (await import("node:fs")).rmSync(copy, { recursive: true, force: true }); }\nconsole.log("dev.db");\n`,
  });
  const resolved = await resolve(root);
  const typeCheck = fresh(resolved);
  assert.match(typeCheck.result.error!, /which exited with code 1: .*which would run inside four other commands that each use Reylo, the most it allows\./);
  assert.deepEqual(typeCheck.runs, [4]);
  assert.deepEqual(fresh(() => reylo(["analyze", "user.sql"])).runs, [4]);
  // At the limit, whichever command is next is refused, and not said to start itself.
  const commands = [1, 2, 3, 4].map((n) => `direct_url ${join(root, String(n), ".reylo.yaml")}`).join("\n");
  const said = '.reylo.yaml: "direct_url" runs `node db.mjs`, which would run inside four other commands that each use Reylo, the most it allows. Inside them, pass --url to each reylo command.';
  assert.equal(resolveProject(await engine("postgres"), root, { ...ENV, [RUNNING]: commands }).error, said);
  assert.equal(reylo(["analyze", "user.sql"], { [RUNNING]: commands }).stderr, `reylo analyze: ${said}\n`);
});

test("a migrate.schema command that reads the schema through Reylo is refused", () => {
  const { fresh, reylo } = project({ ".reylo.yaml": "direct_url: sqlite:app.db\nmigrate:\n  schema: $(node schema.mjs)\n", "reylo/migrations/.gitkeep": "", "schema.mjs": `reylo(["db", "push"]);\n` });
  const { result, runs } = fresh(() => reylo(["db", "push"]));
  assert.notEqual(result.status, 0);
  assert.ok(result.stderr.includes('.reylo.yaml: "migrate.schema" runs `node schema.mjs`, which runs a reylo command that reads migrate.schema in '), result.stderr);
  assert.ok(!result.stderr.includes("exited with"), result.stderr);
  assert.deepEqual(runs, [2]);
});

test("a generator that runs reylo generate is refused", () => {
  const { fresh, reylo } = project({ ".reylo.yaml": "direct_url: sqlite:app.db\ngenerators:\n  all: [node, all.mjs, --token, \"${TOKEN}\"]\n", ".env": "TOKEN=t0k\n", "all.mjs": `reylo(["generate"]);\n` });
  const { result, runs } = fresh(() => reylo(["generate"]));
  assert.notEqual(result.status, 0);
  assert.ok(result.stderr.includes("all: runs a command which runs reylo generate on its own project, "), result.stderr);
  assert.ok(!result.stderr.includes("t0k"), result.stderr);
  assert.deepEqual(runs, [2]);
});

// `node` with the preload, as a project's file writes it, but for where the preload is.
const PRELOADED = `node --import ${REGISTER} db.mjs`;
/** A program run under the preload, which imports one query. */
const main = (root: string) => {
  writeFileSync(join(root, "main.mjs"), `import user from "./user.sql";\nconsole.log(user.params.join());\n`);
  const { status, stdout, stderr } = spawnSync(process.execPath, ["--no-warnings", "--import", REGISTER, "main.mjs"], { cwd: root, env: ENV, encoding: "utf8" });
  return { status, stdout, stderr };
};

test("under the preload, a direct_url script may import its project's .sql files", () => {
  // One can't be typed, which its own import in the app says, and the script's doesn't stop it.
  const { root, fresh, reylo } = project({
    ".reylo.yaml": `direct_url: "sqlite:$(${PRELOADED})"\n`,
    "broken.sql": "select nope from users",
    "users.sql": "select id, name from users",
    "db.mjs": `import { where } from "reylo";\nimport users, { raw } from "./users.sql";\nimport broken from "./broken.sql";\n${TABLE}const first = users.extend(where\`\${users.$id} = \${1}\`);\nif (raw.length && broken && first) console.log("dev.db");\n`,
  });
  assert.deepEqual(fresh(() => main(root)), { result: { status: 0, stdout: "id\n", stderr: "" }, runs: [2] });
  const binary = fresh(() => reylo(["analyze", "user.sql"]));
  assert.deepEqual([binary.result.status, binary.result.stderr, binary.runs], [0, "", [2]]);
});

test("under the preload, a direct_url script that runs an imported query ends by itself, or is refused", () => {
  const run = `const { reylo: adapter } = await import("reylo/adapters/node-sqlite");\nconst { default: user } = await import("./user.sql");\nif (adapter(db).run(user, { id: 1 }) !== null) throw new Error("a row");\n`;
  const ends = project({ ".reylo.yaml": `direct_url: "sqlite:$(${PRELOADED})"\n`, "db.mjs": `if (!existsSync("dev.db")) {\n${TABLE.replace(/^import .*\n/, `const { DatabaseSync } = await import("node:sqlite");\n`)}${run}}\nconsole.log("dev.db");\n` });
  assert.deepEqual(ends.fresh(() => main(ends.root)), { result: { status: 0, stdout: "id\n", stderr: "" }, runs: [2] });
  const never = project({ ".reylo.yaml": `direct_url: "sqlite:$(${PRELOADED})"\n`, "db.mjs": `${TABLE}${run}console.log("dev.db");\n` });
  const { result, runs } = never.fresh(() => main(never.root));
  assert.equal(result.status, 1);
  assert.ok(result.stderr.includes(`Error: ${join(never.root, "user.sql")}: ${refused(never.root, PRELOADED)}\n`), result.stderr);
  assert.deepEqual(runs, [2]);
});

test("a query that can't be typed inside its project's command throws wherever it would run, under Bun's plugin too", async () => {
  const { root } = project({ ".reylo.yaml": "direct_url: sqlite:missing.db\n" });
  let load!: (args: { path: string }) => Promise<{ contents: string } | undefined>;
  bunPlugin().setup({ onLoad: ({ filter }, callback) => void (filter.test("user.sql") && (load = callback)) });
  const path = join(root, "user.sql");
  const before = process.env[RUNNING];
  try {
    // Another project's command changes nothing of this one's.
    process.env[RUNNING] = `direct_url ${join(root, "other", ".reylo.yaml")}`;
    await assert.rejects(load({ path }), /missing\.db/);
    // Nor does a generator's, which runs once the queries are typed.
    process.env[RUNNING] = `generators.routes ${join(root, ".reylo.yaml")}`;
    await assert.rejects(load({ path }), /missing\.db/);
    process.env[RUNNING] = `migrate.schema ${join(root, ".reylo.yaml")}`;
    const { contents } = (await load({ path }))!;
    const { default: query, raw, sql, params } = await import(`data:text/javascript,${encodeURIComponent(contents)}`);
    assert.equal(raw, "select id, name from users where id = :id");
    assert.equal(await query, query);
    assert.equal(query.extend(), query);
    assert.equal(query.bindParams({ id: 1 }).query, query);
    const { reylo } = await import("../src/adapters/node-sqlite.ts");
    const db = new DatabaseSync(":memory:");
    const uses = [() => reylo(db).run(query, { id: 1 }), () => query["~standard"], () => query.sql, () => ({ ...query }), () => `${sql}`, () => sql.text, () => [...params]];
    for (const use of uses) assert.throws(use, /user\.sql: .*missing\.db/, String(use));
    assert.throws(() => db.prepare(sql), TypeError);
  } finally {
    if (before === undefined) delete process.env[RUNNING];
    else process.env[RUNNING] = before;
    await releaseConnections();
  }
});
