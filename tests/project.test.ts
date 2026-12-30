import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join, relative, sep } from "node:path";
import { engine } from "../src/engine.ts";
import { nativeBinary } from "../src/native.ts";
import { connectionStringValue, dialectOf, findProjectFile, interpolate, MANIFESTS, OWN_CONFIG, ownershipCandidates, packageDir, projectMarkers, readEnvFile, resolveProject, sqliteName, sqlitePath, sqliteTarget, sqliteUrl, urlQuery } from "../src/project.ts";
import { projectFileReader } from "../src/migrate-host.ts";
import { Session } from "../src/analyze.ts";

// The engine's core reads the project file, whichever database's engine is asked.

// A project tree: `files` maps a path under a fresh directory to its text.
function tree(files: Record<string, string>): string {
  const root = mkdtempSync(join(tmpdir(), "reylo-project-"));
  for (const [path, text] of Object.entries(files)) {
    mkdirSync(join(root, path, ".."), { recursive: true });
    writeFileSync(join(root, path), text);
  }
  return root;
}

test("ownership watches present manifests until the last one is removed", () => {
  const root = tree({ "package.json": "{}", ".reylo.yaml": "{}", "queries/q.sql": "select 1" });
  const names = () => ownershipCandidates(join(root, "queries"), {}, false).filter((file) => dirname(file) === root && MANIFESTS.includes(basename(file) as typeof MANIFESTS[number]));
  try {
    assert.deepEqual(names(), [join(root, "package.json")]);
    writeFileSync(join(root, "go.mod"), "module example.com/app\n");
    assert.deepEqual(names(), [join(root, "package.json"), join(root, "go.mod")]);
    rmSync(join(root, "package.json"));
    assert.deepEqual(names(), [join(root, "go.mod")]);
    const discovery = ownershipCandidates(join(root, "queries"), {}, true);
    assert.ok(MANIFESTS.every((name) => discovery.includes(join(root, name))));
    rmSync(join(root, "go.mod"));
    assert.deepEqual(names(), MANIFESTS.map((name) => join(root, name)));
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("the files that can move a project are candidates up to the nearest configuration, and up to the package", () => {
  const root = tree({ "app/package.json": "{}", "app/src/source/q/q.sql": "select 1" });
  const env = { [process.platform === "win32" ? "USERPROFILE" : "HOME"]: dirname(root) };
  const from = join(root, "app/src/source/q");
  const holding = (name: string) => ownershipCandidates(from, env).filter((file) => basename(file) === name).map((file) => dirname(file));
  const up = [from, join(root, "app/src/source"), join(root, "app/src"), join(root, "app"), root];
  assert.deepEqual(holding(".reylo.yaml"), up);
  writeFileSync(join(root, "app/.reylo.yaml"), "{}\n");
  assert.deepEqual(holding(".reylo.yaml"), up.slice(0, 4));
  // A folder's own project file ends the search for one, and a package created below the app's still changes whose drivers it runs.
  writeFileSync(join(root, "app/src/source/.reylo.yaml"), "{}\n");
  assert.deepEqual(holding(".reylo.yaml"), up.slice(0, 2));
  assert.deepEqual(holding("package.json"), up.slice(0, 4));
});

test("the type check's URL is DATABASE_URL or direct_url as written, whatever PG variables the environment or the env files set", async () => {
  const e = await engine("postgres");
  // Each driver reads its own set of libpq's variables its own way, so Reylo reads none: a part the URL leaves out stays out.
  const dir = tree({ "package.json": "{}", ".env": "DATABASE_URL=postgres://app@db.internal/\nPGDATABASE=shop\nPGPASSWORD=s3cret\n" });
  const project = resolveProject(e, dir, { PGHOST: "elsewhere", PGUSER: "ci" });
  assert.deepEqual([project.url, project.urlSource], ["postgres://app@db.internal/", "DATABASE_URL in .env"]);
  // A project that builds its URL from them says so, where anyone can read it.
  writeFileSync(join(dir, ".reylo.yaml"), "direct_url: postgres://app:${PGPASSWORD}@db.internal/${PGDATABASE}\n");
  assert.equal(resolveProject(e, dir, {}).url, "postgres://app:s3cret@db.internal/shop");
});

test("a URL names its database as the binary reads it", () => {
  // The binary's reader is held to the same cases (engine/native/src/project.rs).
  const cases: { url: string; dialect: string | null }[] = JSON.parse(readFileSync(new URL("../engine/native/src/url-dialect-cases.json", import.meta.url), "utf8"));
  for (const c of cases) assert.equal(dialectOf(c.url) ?? null, c.dialect, c.url);
});

test("a SQL Server connection string Reylo can't honor is refused by what it can't honor, and never with its password", async () => {
  const e = await engine("postgres");
  const root = tree({ "package.json": "{}" });
  const r = resolveProject(e, root, { DATABASE_URL: "Server=db;Database=app;User ID=sa;Password=S3cret;Failover Partner=db2" });
  assert.equal(r.dialect, "sqlserver");
  // Right after the password, which an unquoted ; may have cut short, the keyword is named and its value is not.
  assert.equal(r.error, "Cannot read the SQL Server connection (DATABASE_URL in the environment): Failover Partner=… is not a setting Reylo can connect with: Reylo connects to the one server Server= names, and fails over to no partner.");
  // Another database's connection string is not SQL Server's, and says so by the keyword SQL Server doesn't have.
  const npgsql = resolveProject(e, root, { DATABASE_URL: "Host=db;Database=app;Username=me;Password=S3cret" });
  assert.match(npgsql.error!, /Host is not a keyword of SQL Server's connection strings/);
  for (const error of [r.error, npgsql.error]) assert.doesNotMatch(error!, /S3cret/);
  assert.equal(resolveProject(e, root, { DATABASE_URL: "Server=db;Database=app;Integrated Security=true" }).error, undefined);
});

test("a SQLite URL names its file as the binary reads it", { skip: process.platform === "win32" && "the cases are POSIX paths, which Windows reads otherwise" }, () => {
  // The binary's reader is held to the same cases (engine/core/src/url.rs).
  const cases: { url: string; path: string | null; target?: string }[] = JSON.parse(readFileSync(new URL("../engine/core/src/sqlite-url-cases.json", import.meta.url), "utf8"));
  for (const c of cases) {
    if (c.path === null) {
      assert.throws(() => sqlitePath(c.url, "/app"), /Cannot read the SQLite URL/, c.url);
      continue;
    }
    assert.equal(sqlitePath(c.url, "/app"), c.path, c.url);
    // What the analysis opens: the URL's options carried in a SQLite URI, which names the same file.
    const target = sqliteTarget(c.url, "/app");
    assert.equal(target, c.target ?? c.path, c.url);
    if (c.target) assert.equal(sqlitePath(target, "/elsewhere"), c.path, c.url);
  }
});

test("a SQLite file written back as a URL reads as itself, its options kept", () => {
  for (const path of ["/tmp/C#/app/dev.db", "/cwd/a?b.db", "/x%20y/dev.db", "/plain/dev.db"]) {
    assert.equal(sqlitePath(sqliteUrl(path, ""), "/"), path);
    const url = sqliteUrl(path, "immutable=1");
    assert.match(url, /^sqlite:/);
    assert.equal(sqlitePath(url, "/"), path);
    assert.equal(urlQuery(url), "immutable=1");
  }
});

test("the project is found as engine/native/src/project-cases.json says, as the binary and the Go module find it", async () => {
  // The binary (engine/native/src/project.rs) and the Go module's search (go/internal/gen/gen_test.go) are held to the same cases.
  type Case = { case: string; tree: Record<string, string>; config?: string; from: string; package: string | null; file: string | null; root?: string; source?: string | null; missing?: string; markers?: string[]; error?: string };
  const table: { manifests: string[]; own_config: string[]; cases: Case[] } = JSON.parse(readFileSync(new URL("../engine/native/src/project-cases.json", import.meta.url), "utf8"));
  assert.deepEqual([...MANIFESTS], table.manifests);
  assert.deepEqual(OWN_CONFIG, table.own_config);
  // Each manifest makes the directory holding it a project's root.
  for (const manifest of MANIFESTS) {
    const root = tree({ [manifest]: "", "db/q.sql": "select 1" });
    assert.equal(packageDir(join(root, "db"), {}), root, manifest);
  }
  const e = await engine("postgres");
  for (const c of table.cases) {
    const root = tree(c.tree);
    const from = join(root, c.from);
    // The search stops at the tree, as at a home directory, so nothing above it is read.
    const env = { [process.platform === "win32" ? "USERPROFILE" : "HOME"]: dirname(root), ...(c.config !== undefined && { REYLO_CONFIG: join(root, c.config) }) };
    // Outside any package, the package directory is the directory itself.
    assert.equal(packageDir(from, env), c.package === null ? from : join(root, c.package), c.case);
    assert.equal(findProjectFile(from, env), c.file === null ? undefined : join(root, c.file), c.case);
    const project = resolveProject(e, from, env);
    assert.equal(project.error, c.error, c.case);
    if (c.error !== undefined) continue;
    assert.equal(project.root, join(root, c.root!), c.case);
    assert.equal(project.package, c.package === null ? project.root : join(root, c.package), c.case);
    assert.deepEqual(projectMarkers(from, env), c.markers!.map((path) => join(root, path)), c.case);
    assert.equal(project.url === undefined ? null : project.urlSource, c.source, c.case);
    if (c.missing !== undefined) assert.equal(project.missingUrl, c.missing, c.case);
  }
});

test("unrelated environment files do not change project ownership", async () => {
  const root = tree({ "package.json": "{}", ".reylo.yaml": "direct_url: postgres://h/root\n", "reylo/migrations/20260101000000_init.sql": "select 1", "packages/db/package.json": "{}", "packages/db/sql/q.sql": "select 1" });
  const from = join(root, "packages/db/sql");
  const env = process.platform === "win32" ? { USERPROFILE: dirname(root) } : { HOME: dirname(root) };
  const e = await engine("postgres");
  const selected = () => {
    const project = resolveProject(e, from, env);
    return [project.root, project.package, project.file, project.cache, join(project.root, "reylo/migrations"), project.url];
  };
  const expected = selected();
  for (const name of [".env", ".env.local"]) {
    const path = join(root, "packages/db", name);
    for (const contents of ["", "PORT=3000\n", "DATABASE_URL=postgres://h/other\n"]) {
      writeFileSync(path, contents);
      assert.deepEqual(selected(), expected, `${name}: ${contents}`);
    }
    rmSync(path);
    assert.deepEqual(selected(), expected, `${name}: removed`);
  }
  const nested = join(root, "packages/db");
  writeFileSync(join(nested, ".env"), "DATABASE_URL=postgres://h/nested\n");
  writeFileSync(join(nested, ".reylo.yaml"), "{}\n");
  const own = resolveProject(e, from, env);
  assert.deepEqual([own.root, own.file, own.cache, join(own.root, "reylo/migrations"), own.url], [nested, join(nested, ".reylo.yaml"), join(nested, "reylo/.cache"), join(nested, "reylo/migrations"), "postgres://h/nested"]);
});

test("an env file reads as dotenv reads it, and as the binary reads it", () => {
  // The binary's reader is held to the same cases (engine/native/src/project.rs).
  const cases: { case: string; env: string; vars: Record<string, string> }[] = JSON.parse(readFileSync(new URL("../engine/native/src/env-file-cases.json", import.meta.url), "utf8"));
  for (const c of cases) assert.deepEqual({ ...readEnvFile(join(tree({ ".env": c.env }), ".env")) }, c.vars, c.case);
  // A file that cannot be read sets nothing, as a missing one does; a byte that is not UTF-8 loses only itself.
  const root = tree({ ".env/x": "" });
  assert.deepEqual({ ...readEnvFile(join(root, ".env")) }, {});
  writeFileSync(join(root, "bytes.env"), Buffer.from("A=caf\xe9\nB=2\n", "latin1"));
  assert.deepEqual({ ...readEnvFile(join(root, "bytes.env")) }, { A: "caf�", B: "2" });
});

// A project file's command runs in sh, and on Windows in Reylo's own shell, which has no printf, which these tests' commands use.
const posixShell = process.platform === "win32" && "its command uses printf, which Reylo's shell on Windows doesn't have";

test("without a project file, DATABASE_URL comes from the environment, then .env.local, then .env", async () => {
  const e = await engine("postgres");
  const root = tree({ "app/package.json": "{}", "app/.env": "DATABASE_URL=postgres://from-env-file/db\n", "app/.env.local": "DATABASE_URL=postgres://from-local/db\n" });
  const dir = join(root, "app");
  assert.equal(findProjectFile(dir, {}), undefined);
  const local = resolveProject(e, dir, {});
  assert.deepEqual([local.url, local.urlSource, local.dialect, local.error], ["postgres://from-local/db", "DATABASE_URL in .env.local", "postgres", undefined]);
  const set = resolveProject(e, dir, { DATABASE_URL: "file:./x.db" });
  assert.deepEqual([set.url, set.urlSource, set.dialect], ["file:./x.db", "DATABASE_URL in the environment", "sqlite"]);
  // A parameter nothing types is an error unless the project file says otherwise (since 2026-10-20).
  assert.equal(local.strictParams, true);
  const loose = tree({ "package.json": "{}", ".reylo.yaml": "direct_url: file:./x.db\nallow_untyped_params: true\n" });
  assert.equal(resolveProject(e, loose, {}).strictParams, false);
  assert.equal(resolveProject(e, tree({ "package.json": "{}", ".reylo.yaml": "direct_url: file:./x.db\n" }), {}).strictParams, true);
  // A Postgres array column holds one dimension unless the file says otherwise.
  assert.equal(resolveProject(e, tree({ "package.json": "{}", ".reylo.yaml": "direct_url: file:./x.db\n" }), {}).allowNestedArrays, false);
  assert.equal(resolveProject(e, tree({ "package.json": "{}", ".reylo.yaml": "direct_url: file:./x.db\nallow_nested_arrays: true\n" }), {}).allowNestedArrays, true);
  // The sqlcommenter comment is on unless the project file turns it off.
  assert.equal(local.sqlcommenter, true);
  assert.equal(resolveProject(e, tree({ "package.json": "{}", ".reylo.yaml": "direct_url: file:./x.db\nsqlcommenter: false\n" }), {}).sqlcommenter, false);
  // `migrate.strict_checks` is accepted by the project file parser.
  assert.equal(resolveProject(e, tree({ "package.json": "{}", ".reylo.yaml": "direct_url: file:./x.db\nmigrate:\n  strict_checks: false\n" }), {}).error, undefined);
});

test("inside a dry run's command, the analyses read its shadow, over direct_url and DATABASE_URL", async () => {
  const e = await engine("postgres");
  const root = tree({ "package.json": "{}", ".reylo.yaml": "direct_url: postgres://u:$(exit 3)@prod/app\n", ".env": "DATABASE_URL=postgres://prod/app\n" });
  const shadow = "postgres://u@prod/reylo_shadow_0123456789";
  const inside = resolveProject(e, root, { REYLO_ANALYSIS_URL: shadow });
  // The command in direct_url never runs: it would fail the project.
  assert.deepEqual([inside.url, inside.urlSource, inside.error, inside.refreshUrl], [shadow, "the shadow database of reylo migrate deploy --dry-run", undefined, undefined]);
  // A URL the caller names wins, as everywhere.
  assert.equal(resolveProject(e, root, { REYLO_ANALYSIS_URL: shadow }, { urlGiven: true }).url, undefined);
  // Empty is unset.
  assert.match(resolveProject(e, root, { REYLO_ANALYSIS_URL: "" }).error ?? "", /runs `exit 3`/);
});

test("the project file sits beside package.json, and its direct_url, env files and allow_ flags apply", async () => {
  const e = await engine("postgres");
  const root = tree({
    "package.json": "{}",
    ".reylo.yaml": "url: postgres://pooler/app\ndirect_url: mysql://root:${DB_PASSWORD}@127.0.0.1:3306/app\nenv: [secrets.env]\nallow_untyped_params: false\napi:\n  routes: api\n",
    "secrets.env": "DB_PASSWORD=hunter2\n",
    "src/db/tsconfig.json": "{}",
  });
  // The tsconfig sits below the package; the project file is the package's.
  const r = resolveProject(e, join(root, "src/db"), {});
  assert.equal(r.file, join(root, ".reylo.yaml"));
  assert.equal(r.root, root);
  // The type check takes the direct connection, and the dialect is its scheme's.
  assert.equal(r.url, "mysql://root:hunter2@127.0.0.1:3306/app");
  assert.equal(r.urlSource, '"direct_url" in ../../.reylo.yaml, DB_PASSWORD in ../../secrets.env');
  assert.equal(r.dialect, "mysql");
  assert.equal(r.strictParams, true);
  assert.equal(r.error, undefined);
  // A file that sets both has named Reylo's connection: nothing to say.
  assert.equal(r.notice, undefined);
  assert.ok(r.watched.includes(join(root, "secrets.env")));
  // A package below with no project file or env file of its own takes the file above it, and watches
  // for its own, which would make it a project of its own.
  const nested = tree({ "package.json": "{}", ".reylo.yaml": "direct_url: file:./a.db\n", "packages/web/package.json": "{}" });
  const web = join(nested, "packages/web");
  const inherited = resolveProject(e, web, {});
  assert.deepEqual([inherited.file, inherited.root, inherited.url, inherited.urlSource], [join(nested, ".reylo.yaml"), nested, "file:./a.db", '"direct_url" in ../../.reylo.yaml']);
  // Its app's SQLite drivers are still its own package's.
  assert.equal(inherited.package, web);
  for (const name of [".reylo.yaml", ".reylo.yml", "reylo/migrations"]) assert.ok(projectMarkers(web, {}).includes(join(web, name)), name);
  writeFileSync(join(web, ".env.local"), "DATABASE_URL=file:./web.db\n");
  assert.equal(findProjectFile(web, {}), join(nested, ".reylo.yaml"));
  assert.deepEqual([resolveProject(e, web, {}).root, resolveProject(e, web, {}).urlSource], [nested, '"direct_url" in ../../.reylo.yaml']);
  // REYLO_CONFIG names the file instead.
  const other = tree({ "elsewhere.yaml": "direct_url: file:./dev.db\n" });
  assert.equal(resolveProject(e, join(root, "src/db"), { REYLO_CONFIG: join(other, "elsewhere.yaml") }).dialect, "sqlite");
});

test("the package is looked for below the home directory, never in it", () => {
  // A stray package.json in the home directory makes no project of it.
  const home = tree({ "package.json": "{}", ".reylo.yaml": "direct_url: file:./home.db\n", "scratch/app/a.sql": "select 1" });
  const app = join(home, "scratch/app");
  const env = process.platform === "win32" ? { USERPROFILE: home } : { HOME: home };
  assert.equal(packageDir(app, env), app);
  assert.equal(findProjectFile(app, env), undefined);
  // Without one, the nearest package at or above.
  assert.equal(packageDir(app, {}), home);
  // A package below it is found from any depth.
  writeFileSync(join(home, "scratch/package.json"), "{}");
  assert.equal(packageDir(app, env), join(home, "scratch"));
  // And a package with no configuration of its own never takes the home directory's.
  assert.equal(findProjectFile(app, env), undefined);
  assert.equal(findProjectFile(app, {}), join(home, ".reylo.yaml"));
});

test("the project file may be named .reylo.yml, and both names beside one package.json are an error", async () => {
  const e = await engine("postgres");
  const yml = tree({ "package.json": "{}", ".reylo.yml": "direct_url: file:./x.db\n" });
  const r = resolveProject(e, yml, {});
  assert.deepEqual([r.file, r.dialect, r.error], [join(yml, ".reylo.yml"), "sqlite", undefined]);
  // Creating the other name would make the project an error, so the type check watches it.
  assert.ok(r.watched.includes(join(yml, ".reylo.yaml")));
  const none = resolveProject(e, tree({ "package.json": "{}" }), {});
  assert.equal(none.file, undefined);
  assert.equal(none.watched.filter((path) => /\.reylo\.ya?ml$/.test(path)).length, 2);
  const both = tree({ "package.json": "{}", ".reylo.yaml": "direct_url: file:./a.db\n", ".reylo.yml": "direct_url: file:./b.db\n" });
  assert.equal(resolveProject(e, both, {}).error, ".reylo.yaml and .reylo.yml are both project files; keep one.");
  // REYLO_CONFIG names the one file, whatever sits beside it; empty, it names none, and the two still are.
  assert.equal(resolveProject(e, both, { REYLO_CONFIG: join(both, ".reylo.yml") }).error, undefined);
  assert.equal(resolveProject(e, both, { REYLO_CONFIG: "" }).error, ".reylo.yaml and .reylo.yml are both project files; keep one.");
  // Two files are said before what is wrong inside one, which keeping the other may leave moot.
  const bothBroken = tree({ "package.json": "{}", ".reylo.yaml": "types:\n  int8: number\n", ".reylo.yml": "direct_url: file:./b.db\n" });
  assert.equal(resolveProject(e, bothBroken, {}).error, ".reylo.yaml and .reylo.yml are both project files; keep one.");
  // A file REYLO_CONFIG names that cannot be read is said so, in the words `reylo analyze` uses.
  const unread = tree({ "package.json": "{}", "conf/.keep": "" });
  assert.equal(resolveProject(e, unread, { REYLO_CONFIG: join(unread, "missing.yaml") }).error, "Cannot read missing.yaml: it does not exist.");
  assert.equal(resolveProject(e, unread, { REYLO_CONFIG: join(unread, "conf") }).error, "Cannot read conf: it is a directory.");
});

test("a types section, removed on 2026-10-20, is refused where it stands, whatever it holds; package.json decides no type", async () => {
  const e = await engine("postgres");
  for (const types of ["types:\n  dates: temporal\n", "types: {}\n", "types:\n  datez: Date\n"]) {
    const root = tree({ "package.json": JSON.stringify({ dependencies: { mariadb: "^3", "@planetscale/database": "^1" } }), ".reylo.yaml": `direct_url: mysql://root@127.0.0.1:3306/app\n\n${types}` });
    const r = resolveProject(e, root, {});
    assert.match(r.error!, /^\.reylo\.yaml:3:1: types: the types section was removed on 2026-10-20\. Reylo now gives every value one type on every driver, whatever the driver's settings: .* Delete the section\.$/, types);
    assert.equal("repr" in r || "driver" in r, false);
    assert.ok(!r.watched.includes(join(root, "package.json")));
  }
  // A key that merely starts with `types` is the engine's to refuse, and a nested `types:` is another section's.
  const nested = tree({ "package.json": "{}", ".reylo.yaml": "direct_url: postgres://x/db\napi:\n  types: whatever\n" });
  assert.equal(resolveProject(e, nested, {}).error, undefined);
});

test("a key the library does not know, and a variable nothing sets, are errors that say where", async () => {
  const e = await engine("postgres");
  const typo = tree({ "package.json": "{}", ".reylo.yaml": "direct_url: postgres://x/db\n\nstirct: true\n" });
  assert.match(resolveProject(e, typo, {}).error!, /^\.reylo\.yaml:3:1: unknown field `stirct`/);
  // The old names have no alias: each is unknown, and its error says what to write instead.
  const renamedTo = (key: string) => `.reylo.yaml:2:1: unknown field \`${key}\`: the key is \`allow_untyped_params\` since 0.8.0, and reads the other way round: write \`allow_untyped_params: true\` for \`${key}: false\`, and delete \`${key}: true\`, the default`;
  const renamed = tree({ "package.json": "{}", ".reylo.yaml": "direct_url: postgres://x/db\nstrict: true\n" });
  assert.equal(resolveProject(e, renamed, {}).error, renamedTo("strict"));
  const renamedAgain = tree({ "package.json": "{}", ".reylo.yaml": "direct_url: file:./x.db\nstrict_params: false\n" });
  assert.equal(resolveProject(e, renamedAgain, {}).error, renamedTo("strict_params"));
  // A variable falls back, as in a shell, where it is unset or empty; the fallback may name another.
  const fallback = (url: string, env: Record<string, string>) => resolveProject(e, tree({ "package.json": "{}", ".reylo.yaml": `direct_url: ${url}\n` }), env);
  assert.equal(fallback("${BUILD:-${DEV}}", { BUILD: "postgres://build/db", DEV: "postgres://dev/db" }).url, "postgres://build/db");
  assert.equal(fallback("${BUILD:-${DEV}}", { DEV: "postgres://dev/db" }).url, "postgres://dev/db");
  assert.equal(fallback("${BUILD:-${DEV}}", { BUILD: "", DEV: "postgres://dev/db" }).url, "postgres://dev/db");
  assert.equal(fallback("postgres://${HOST:-localhost}/db", {}).url, "postgres://localhost/db");
  assert.equal(fallback("${A:-${B:-postgres://c/db}}", {}).url, "postgres://c/db");
  assert.match(fallback("${BUILD:-${DEV}}", {}).error!, /^\.reylo\.yaml: "direct_url" names \$\{DEV\}, which neither the environment nor/);
  const unset = tree({ "package.json": "{}", ".reylo.yaml": "direct_url: ${NOPE}\n" });
  const r = resolveProject(e, unset, {});
  assert.equal(r.url, undefined);
  assert.match(r.error!, /^\.reylo\.yaml: "direct_url" names \$\{NOPE\}, which neither the environment nor/);
  // A name starts with a letter or `_`, as in a shell: `${1X}` is text.
  assert.equal(fallback("postgres://h/${1X}", { "1X": "one" }).url, "postgres://h/${1X}");
  // A column counts characters, as `reylo analyze` counts them.
  assert.match(resolveProject(e, tree({ "package.json": "{}", ".reylo.yaml": '{env: ["\u{1F600}"], bogus: 2}\n' }), {}).error!, /^\.reylo\.yaml:1:14: unknown field `bogus`/);
  // A scheme reylo does not read names no dialect.
  const odd = tree({ "package.json": "{}", ".reylo.yaml": "direct_url: ./dev.db\n" });
  assert.match(resolveProject(e, odd, {}).error!, /^Cannot tell the database from the URL \("direct_url" in \.reylo\.yaml\)/);
});

test("a $(command) that is a whole value of a SQL Server connection string is written as a value there", { skip: posixShell }, async () => {
  const e = await engine("postgres");
  const root = tree({ "package.json": "{}", ".reylo.yaml": `direct_url: Server=db;User ID=sa;Password=$(printf 'a;b"c');Database=app\n` });
  const r = resolveProject(e, root, {});
  assert.equal(r.error, undefined);
  assert.equal(r.url, `Server=db;User ID=sa;Password='a;b"c';Database=app`);
  assert.equal(r.dialect, "sqlserver");
  // The engine's reader of a connection string writes a value back the same way (engine/core/src/url/sqlserver.rs).
  const written: [string, string][] = [["=starts", '"=starts"'], ["plain", "plain"], ["a;b", '"a;b"'], ["it's", '"it\'s"'], ['say "hi"', `'say "hi"'`], [" padded ", '" padded "'], ["", '""'], [`both ' and "`, `"both ' and """`]];
  for (const [value, quoted] of written) assert.equal(connectionStringValue(value), quoted, value);
});

test("a variable reads as engine/core/src/variable-cases.json says, as the engine reads it", () => {
  // The engine's `substitute` is held to the same cases (engine/core/src/substitute.rs).
  const cases: { case: string; text: string; vars: Record<string, string>; value: string; read: string[]; unset: string[] }[] = JSON.parse(readFileSync(new URL("../engine/core/src/variable-cases.json", import.meta.url), "utf8"));
  for (const c of cases) assert.deepEqual(interpolate(c.text, (name) => (Object.hasOwn(c.vars, name) ? c.vars[name] : undefined)), { value: c.value, read: c.read, unset: c.unset }, c.case);
});

// Every key of the library's, each reading a variable from the environment, the env files it names, or a fallback.
const EVERY_KEY = {
  "package.json": "{}",
  ".reylo.yaml": "direct_url: file:./x.db\nenv: [.env.${STAGE}, .env]\nallow_untyped_params: ${LOOSE:-false}\nallow_nested_arrays: ${NESTED}\nsqlcommenter: ${COMMENTS:-true}\ndir: ${REYLO_DIR:-db}\njs:\n  brand_ids: ${BRAND_IDS:-false}\n  codecs:\n    decimal: ${DECIMAL}\nmigrate:\n  exclude:\n    tables: [${EXTRA_TABLE:-audit_*}]\n  strict_checks: ${STRICT}\nshadow_url: ${SHADOW_URL}\ngenerators:\n  py: [uvx, gen, --token, ${TOKEN}]\n",
  ".env.test": "LOOSE=true\nDECIMAL=number\n",
  ".env": "LOOSE=false\nNESTED=true\nSTRICT=false\n",
};

/** What `resolveProject` makes of EVERY_KEY, through `reader`, and of files that name variables nothing sets. */
function readsEveryKey(reader: Parameters<typeof resolveProject>[0]) {
  const root = tree(EVERY_KEY);
  const r = resolveProject(reader, root, { STAGE: "test", COMMENTS: "false" });
  assert.equal(r.error, undefined);
  // Booleans and an enum, the first file to set a variable winning, the environment over every file.
  assert.deepEqual([r.strictParams, r.allowNestedArrays, r.brandIds, r.sqlcommenter, r.codecs], [false, true, false, false, { decimal: "number" }]);
  assert.equal(r.cache, join(root, "db", ".cache"));
  assert.deepEqual(r.exclude, { tables: ["audit_*"] });
  assert.ok(r.watched.includes(join(root, ".env.test")));
  // `shadow_url` and the generator's token need variables nothing sets, and the type check reads neither.
  // One it reads is refused, naming it.
  const project = (yaml: string) => tree({ "package.json": "{}", ".reylo.yaml": `direct_url: file:./x.db\n${yaml}` });
  assert.equal(resolveProject(reader, project("dir: ${REYLO_DIR}\n"), {}).error, '.reylo.yaml: "dir" names ${REYLO_DIR}, which neither the environment nor .env.local nor .env sets.');
  // `migrate.exclude` is the migrations' to read and refuse, never the type check's.
  const exclude = resolveProject(reader, project("migrate:\n  exclude:\n    tables: [${EXTRA_TABLE}]\n"), {});
  assert.equal(exclude.error, undefined);
  assert.equal(exclude.need("migrate.exclude"), '.reylo.yaml: "migrate.exclude.tables" names ${EXTRA_TABLE}, which neither the environment nor .env.local nor .env sets.');
  assert.equal(exclude.need("dir"), undefined);
  // What a variable holds is a value of its own key, read as that key's type, so it can't write a key, one that runs a command least of all.
  assert.equal(resolveProject(reader, project("migrate: { strict_checks: ${S:-true} }\n"), { S: 'true, schema: "$(touch pwned)"' }).error, ".reylo.yaml:2:27: migrate.strict_checks: invalid type: map, expected a boolean");
  // A quoted variable nothing sets is named as a bare one is.
  assert.equal(resolveProject(reader, project('js:\n  codecs:\n    decimal: "${DECIMAL}"\n'), {}).error, '.reylo.yaml: "js.codecs.decimal" names ${DECIMAL}, which neither the environment nor .env.local nor .env sets.');
  // The env files are named from the environment alone.
  assert.equal(resolveProject(reader, root, {}).error, '.reylo.yaml: "env" names ${STAGE}, which the environment does not set.');
  // A boolean that needs a variable nothing sets refuses the file, naming it.
  assert.equal(resolveProject(reader, project("allow_untyped_params: ${LOOSE}\n"), {}).error, '.reylo.yaml: "allow_untyped_params" names ${LOOSE}, which neither the environment nor .env.local nor .env sets.');
}

test("every key reads its variables from the environment and the env files the environment names", async () => {
  readsEveryKey(await engine("postgres"));
});

test("the deploy's WebAssembly module reads the project file's variables as the engine does", async () => {
  readsEveryKey((await projectFileReader()) as Parameters<typeof resolveProject>[0]);
});

test("a $(command) in direct_url is replaced by what it prints, once per process, percent-encoded in the user or password", { skip: posixShell }, async () => {
  const e = await engine("postgres");
  // The command counts its runs in a file beside it, and prints a password a URL cannot hold as it is.
  const root = tree({ "package.json": "{}", ".reylo.yaml": "direct_url: postgres://app:$(echo run >> runs.txt; printf 'p@ss/w?rd&x')@db.internal:5432/app\n" });
  const runs = () => readFileSync(join(root, "runs.txt"), "utf8").split("\n").filter(Boolean).length;
  const r = resolveProject(e, root, {});
  assert.equal(r.error, undefined);
  assert.equal(r.url, "postgres://app:p%40ss%2Fw%3Frd%26x@db.internal:5432/app");
  assert.equal(decodeURIComponent(new URL(r.url!).password), "p@ss/w?rd&x");
  // Where the URL came from, never what the command printed.
  assert.equal(r.urlSource, '"direct_url" in .reylo.yaml');
  assert.equal(r.dialect, "postgres");
  // Resolved again, as every build step and the type check do, the command does not run again.
  assert.equal(resolveProject(e, root, {}).url, r.url);
  assert.equal(runs(), 1);
  // A refused login runs it again.
  assert.equal(r.refreshUrl!(), r.url);
  assert.equal(runs(), 2);
  // A URL with no command has nothing to refresh.
  assert.equal(resolveProject(e, tree({ "package.json": "{}", ".reylo.yaml": "direct_url: postgres://x/db\n" }), {}).refreshUrl, undefined);
  // A command that is the whole value prints a URL, taken as printed.
  const whole = tree({ "package.json": "{}", ".reylo.yaml": "direct_url: $(printf 'mysql://root:p@ss@127.0.0.1:3306/app')\n" });
  assert.deepEqual([resolveProject(e, whole, {}).url, resolveProject(e, whole, {}).dialect], ["mysql://root:p@ss@127.0.0.1:3306/app", "mysql"]);
});

test("a command's variables are its shell's, from the environment and the env files, and no value is read as shell syntax", { skip: posixShell }, async () => {
  const e = await engine("postgres");
  const root = tree({
    "package.json": "{}",
    ".reylo.yaml": "direct_url: postgres://app:$(printf %s \"$DB_PASSWORD\")@$(printf %s \"$DB_HOST\")/app\n",
    ".env": "DB_PASSWORD=$(touch pwned)\nDB_HOST=from-env-file\n",
  });
  const r = resolveProject(e, root, { DB_HOST: "from-environment" });
  assert.equal(r.url, `postgres://app:${encodeURIComponent("$(touch pwned)")}@from-environment/app`);
  assert.equal(existsSync(join(root, "pwned")), false);
  // Reylo's own ${VAR}, outside a command, puts its value in as it is, never as a command.
  const text = tree({ "package.json": "{}", ".reylo.yaml": "direct_url: postgres://app:${DB_PASSWORD}@h/app\n", ".env": "DB_PASSWORD=$(touch pwned)\n" });
  assert.equal(resolveProject(e, text, {}).url, "postgres://app:$(touch pwned)@h/app");
  assert.equal(existsSync(join(text, "pwned")), false);
});

// What each printed to stderr, its paths shortened, and what the message gives of it.
const CRASHES: Record<string, [stderr: string, said: string]> = {
  "a .sql file Node imports with no preload": [
    `node:internal/modules/esm/get_format:243\n  throw new ERR_UNKNOWN_FILE_EXTENSION(ext, filepath);\n        ^\n\nTypeError [ERR_UNKNOWN_FILE_EXTENSION]: Unknown file extension ".sql" for /app/users.sql\n    at Object.getFileProtocolModuleFormat [as file:] (node:internal/modules/esm/get_format:243:9) {\n  code: 'ERR_UNKNOWN_FILE_EXTENSION'\n}\n\nNode.js v26.13.1\n`,
    'TypeError [ERR_UNKNOWN_FILE_EXTENSION]: Unknown file extension ".sql" for /app/users.sql. Add --import reylo/register to the command',
  ],
  "Node, after a warning": [
    `(node:71) ExperimentalWarning: SQLite is an experimental feature and might change at any time\n(Use \`node --trace-warnings ...\` to show where the warning was created)\nfile:///app/db.mjs:4\n  error: new Error("unused"),\n         ^\n\nError: no database for this branch.\n    at file:///app/db.mjs:4:7 {\n  [cause]: Error: inner\n}\n`,
    "Error: no database for this branch",
  ],
  "Node, where a command it ran failed": [
    `Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?\nnode:internal/errors:999\n  const err = new Error(message);\n              ^\n\nError: Command failed: docker compose up\n    at genericNodeError (node:internal/errors:999:15)\n`,
    "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?",
  ],
  "Node, where it read the stderr of a command it ran": [
    `node:internal/errors:999\n  const err = new Error(message);\n              ^\n\nError: Command failed: cat seed.sql\ncat: seed.sql: No such file or directory\n\n    at genericNodeError (node:internal/errors:999:15)\n`,
    "cat: seed.sql: No such file or directory",
  ],
  "Bun": [`3 | throw new TypeError("a: b")\n          ^\nTypeError: a: b\n      at /app/db.ts:3:11\n\nBun v1.4.3 (macOS arm64)\n`, "TypeError: a: b"],
  "Bun, from the system": [`1 | readFileSync("seed.sql")\n    ^\nENOENT: no such file or directory, open 'seed.sql'\n    path: "seed.sql",\n`, "ENOENT: no such file or directory, open 'seed.sql'"],
  "Bun, where a command it ran failed": [`cat: seed.sql: No such file or directory\n1 | await $\`cat seed.sql\`\n           ^\nShellError: Failed with exit code 1\n`, "cat: seed.sql: No such file or directory"],
  "Python": [`Traceback (most recent call last):\n  File "/app/db.py", line 9, in <module>\n    connect()\npsycopg.errors.ConnectionException: connection refused\n`, "psycopg.errors.ConnectionException: connection refused"],
  "Python, where a command it ran failed": [`cat: seed.sql: No such file or directory\nTraceback (most recent call last):\n  File "/app/db.py", line 2, in <module>\nsubprocess.CalledProcessError: Command ['cat', 'seed.sql'] returned non-zero exit status 1.\n`, "cat: seed.sql: No such file or directory"],
  "sh": ["sh: op: command not found\n", "sh: op: command not found"],
  "psql": [`psql: error: connection to server at "127.0.0.1", port 1 failed: Connection refused\n\tIs the server running on that host and accepting TCP/IP connections?\n`, 'psql: error: connection to server at "127.0.0.1", port 1 failed: Connection refused'],
  "psql, after a notice": [`psql:a.sql:1: NOTICE:  extension "citext" already exists, skipping\npsql:a.sql:2: ERROR:  relation "users" does not exist\n`, 'psql:a.sql:2: ERROR:  relation "users" does not exist'],
  "usage after the reason": ["\nunknown flag: --bogus\n\nUsage:  docker ps [OPTIONS]\n", "unknown flag: --bogus"],
  "a long line": [`Error: ${"x".repeat(400)}\n`, `Error: ${"x".repeat(293)}`],
};

test("a command that crashes is an error that gives its reason, the same from the type check and the binary", { skip: posixShell }, async () => {
  const e = await engine("postgres");
  for (const [name, [stderr, said]] of Object.entries(CRASHES)) {
    const root = tree({ "package.json": "{}", ".reylo.yaml": "direct_url: $(cat stderr.txt >&2; exit 1)\n", "stderr.txt": stderr, "q.sql": "select 1 as one" });
    const error = `.reylo.yaml: "direct_url" runs \`cat stderr.txt >&2; exit 1\`, which exited with code 1: ${said}.`;
    assert.equal(resolveProject(e, root, {}).error, error, name);
    assert.equal(spawnSync(nativeBinary(), ["analyze", "q.sql"], { cwd: root, encoding: "utf8", env: { PATH: process.env.PATH } }).stderr, `reylo analyze: ${error}\n`, name);
  }
});

test("a command that fails, prints nothing or is left open is an error that names it, and runs nothing more", { skip: posixShell }, async () => {
  const e = await engine("postgres");
  const failing = tree({ "package.json": "{}", ".reylo.yaml": "direct_url: postgres://app:$(echo 'no item matches' >&2; exit 3)@h/app\n" });
  const r = resolveProject(e, failing, {});
  assert.equal(r.url, undefined);
  assert.equal(r.error, `.reylo.yaml: "direct_url" runs \`echo 'no item matches' >&2; exit 3\`, which exited with code 3: no item matches.`);
  const empty = tree({ "package.json": "{}", ".reylo.yaml": "direct_url: postgres://app:$(true)@h/app\n" });
  assert.equal(resolveProject(e, empty, {}).error, '.reylo.yaml: "direct_url" runs `true`, which printed nothing.');
  // Every carriage return and line feed it ends with is dropped, as `reylo analyze` drops them.
  const returns = tree({ "package.json": "{}", ".reylo.yaml": "direct_url: postgres://app:$(printf 'pw\\r')@h/app\n" });
  assert.equal(resolveProject(e, returns, {}).url, "postgres://app:pw@h/app");
  const onlyReturn = tree({ "package.json": "{}", ".reylo.yaml": "direct_url: postgres://app:$(printf '\\r\\n')@h/app\n" });
  assert.equal(resolveProject(e, onlyReturn, {}).error, ".reylo.yaml: \"direct_url\" runs `printf '\\r\\n'`, which printed nothing.");
  const open = tree({ "package.json": "{}", ".reylo.yaml": "direct_url: postgres://app:$(printf x@h/app\n" });
  assert.equal(resolveProject(e, open, {}).error, '.reylo.yaml: "direct_url" opens $( at column 16 and never closes it.');
  // Its column counts characters, as `reylo analyze` counts them.
  const wide = tree({ "package.json": "{}", ".reylo.yaml": 'direct_url: "postgres://\u00fc\u{1F600}:$(printf x@h/app"\n' });
  assert.equal(resolveProject(e, wide, {}).error, '.reylo.yaml: "direct_url" opens $( at column 15 and never closes it.');
  // A command a signal ends is said so, the signal named.
  const killed = tree({ "package.json": "{}", ".reylo.yaml": "direct_url: postgres://app:$(kill -TERM $$)@h/app\n" });
  assert.equal(resolveProject(e, killed, {}).error, '.reylo.yaml: "direct_url" runs `kill -TERM $$`, which ended on SIGTERM.');
  // A variable nothing sets is said first, and the command, which may ask for a password, never runs.
  const unset = tree({ "package.json": "{}", ".reylo.yaml": "direct_url: postgres://${NOPE}:$(touch ran; printf x)@h/app\n" });
  assert.match(resolveProject(e, unset, {}).error!, /names \$\{NOPE\}/);
  assert.equal(existsSync(join(unset, "ran")), false);
});

test("a file: URL Node reads as no file is an error that names it and where it came from", { skip: process.platform === "win32" && "Windows reads a URL's host as a share" }, async () => {
  const e = await engine("postgres");
  const root = tree({ "package.json": "{}" });
  assert.equal(resolveProject(e, root, { DATABASE_URL: "file://db.example/app.db" }).error, "Cannot read the SQLite URL file://db.example/app.db (DATABASE_URL in the environment): its host must be localhost or empty, not db.example.");
  assert.equal(resolveProject(e, root, { DATABASE_URL: "file:///var/a%2Fb.db" }).error, "Cannot read the SQLite URL file:///var/a%2Fb.db (DATABASE_URL in the environment): its path encodes a separator.");
  assert.equal(resolveProject(e, root, { DATABASE_URL: "file://localhost/var/app.db" }).error, undefined);
});

// The type check never reads url, and a file that sets it alone is told to set direct_url.
const NOTICE = ".reylo.yaml: Reylo does not read url; set direct_url to the dev database Reylo reads your types from (it uses DATABASE_URL meanwhile)";

test("url is never the type check's connection: alone, it draws a notice and DATABASE_URL is used; direct_url wins; both draw nothing", async () => {
  const e = await engine("postgres");
  // url alone: DATABASE_URL, from the environment or an env file, and one notice that names direct_url.
  const alone = tree({ "package.json": "{}", ".reylo.yaml": "url: postgres://prod-pooler/app\n", ".env": "DATABASE_URL=postgres://dev/app\n" });
  const fromFile = resolveProject(e, alone, {});
  assert.deepEqual([fromFile.url, fromFile.urlSource, fromFile.error, fromFile.notice], ["postgres://dev/app", "DATABASE_URL in .env", undefined, NOTICE]);
  const fromEnv = resolveProject(e, alone, { DATABASE_URL: "file:./dev.db" });
  assert.deepEqual([fromEnv.url, fromEnv.urlSource, fromEnv.dialect, fromEnv.notice], ["file:./dev.db", "DATABASE_URL in the environment", "sqlite", NOTICE]);
  // Nothing in url is resolved or checked: an unset variable or an odd scheme there is for the host that serves the queries through it to report.
  const unread = tree({ "package.json": "{}", ".reylo.yaml": "url: ${NOPE}/x\n" });
  assert.deepEqual([resolveProject(e, unread, { DATABASE_URL: "postgres://dev/app" }).url, resolveProject(e, unread, { DATABASE_URL: "postgres://dev/app" }).error], ["postgres://dev/app", undefined]);
  // With no DATABASE_URL either, there is no connection, and the error says why url is not one.
  const none = resolveProject(e, tree({ "package.json": "{}", ".reylo.yaml": "url: postgres://prod-pooler/app\n" }), {});
  assert.equal(none.url, undefined);
  assert.equal(none.error, undefined);
  assert.equal(none.missingUrl, "No database URL: .reylo.yaml sets url, which Reylo does not read; set direct_url there, or DATABASE_URL in the environment, .env.local or .env.");
  // direct_url wins over DATABASE_URL, and with url beside it nothing is said.
  const both = resolveProject(e, tree({ "package.json": "{}", ".reylo.yaml": "url: postgres://prod-pooler/app\ndirect_url: postgres://dev/app\n" }), { DATABASE_URL: "postgres://elsewhere/app" });
  assert.deepEqual([both.url, both.urlSource, both.notice], ["postgres://dev/app", '"direct_url" in .reylo.yaml', undefined]);
  // Without a project file, or without url in it, nothing is said either.
  assert.equal(resolveProject(e, tree({ "package.json": "{}" }), {}).notice, undefined);
  assert.equal(resolveProject(e, tree({ "package.json": "{}", ".reylo.yaml": "allow_untyped_params: true\n" }), {}).notice, undefined);
  assert.equal(resolveProject(e, tree({ "package.json": "{}" }), {}).missingUrl, 'No database URL: set DATABASE_URL in the environment, .env.local or .env, or "direct_url" in .reylo.yaml.');
});

test("reylo/.cache/ names an entry by its statement, then its server: never by url or a password", async () => {
  const entry = async (yaml: string, env: Record<string, string>) => {
    const session = await Session.open(tree({ "package.json": "{}", ".reylo.yaml": yaml }), env);
    await session.close();
    return basename(session.entryFile("select 1")).replace(/\.json$/, "").split("-");
  };
  const [statement, dev] = await entry("allow_untyped_params: false\n", { DATABASE_URL: "postgres://dev/app" });
  // url alone names it like no url at all, and like a direct_url that names the same database;
  // the password is not part of it.
  assert.deepEqual(await entry("url: postgres://prod-pooler/app\n", { DATABASE_URL: "postgres://dev/app" }), [statement, dev]);
  assert.deepEqual(await entry("direct_url: postgres://:secret@dev/app\n", {}), [statement, dev]);
  // Another database of the dialect: the same statement, another server.
  const [same, other] = await entry("allow_untyped_params: false\n", { DATABASE_URL: "postgres://ci@127.0.0.1:5432/test" });
  assert.equal(same, statement);
  assert.notEqual(other, dev);
  // With no URL and every engine installed, as reylo's own install has them, the dialect stays
  // Postgres: the same statement, and no server.
  assert.equal((await entry("allow_untyped_params: false\n", {}))[0], statement);
  // Another dialect is another statement.
  assert.notEqual((await entry("allow_untyped_params: false\n", { DATABASE_URL: "mysql://root@127.0.0.1:3306/app" }))[0], statement);
});

test("reylo/.cache/ names a SQLite database's entry from the project's real directory, as the binary names it", async () => {
  // The binary is held to the same cases (engine/core/src/url.rs). `<link>` is a link to the project,
  // `<real>`; of what is below it, `current` and `linked.db` are links, and `dangling` one to nothing.
  // `windows` is the name Windows gives where it is another: it takes a `..` before it follows a link.
  const cases: { root: string; url: string; name: string; windows?: string }[] = JSON.parse(readFileSync(new URL("../engine/core/src/sqlite-name-cases.json", import.meta.url), "utf8"));
  const base = realpathSync.native(tree({ "b/proj/package.json": "{}", "b/proj/data/x.db": "", "a/shared.db": "", "elsewhere/v1/app.db": "" }));
  const real = join(base, "b", "proj");
  const link = join(base, "a", "link");
  symlinkSync(real, link, "dir");
  symlinkSync(join(base, "elsewhere", "v1"), join(real, "current"), "dir");
  symlinkSync(join(base, "nowhere"), join(real, "dangling"), "dir");
  symlinkSync(join(base, "elsewhere", "v1", "app.db"), join(real, "linked.db"), "file");
  const named = async (root: string, url: string) => {
    const session = await Session.open(root, { DATABASE_URL: url });
    await session.close();
    return basename(session.entryFile("select 1"));
  };
  const suffix = (name: string) => `-${createHash("sha256").update(name).digest("hex").slice(0, 16)}.json`;
  const windows = process.platform === "win32";
  for (const c of cases) {
    const at = c.root.replace("<real>", real).replace("<link>", link).replaceAll("/", sep);
    // A `file://` URL writes a Windows path after a slash and with slashes, which it is read without.
    const url = c.url.replace("<base>", windows && c.url.startsWith("file://") ? `/${base.replaceAll("\\", "/")}` : base);
    // Any other absolute path is as the URL writes it, and one from the project takes the system's separator.
    const path = (name: string) => (/^(file|sqlite):<base>/.test(c.url) ? name : name.replaceAll("/", sep)).replace("<real>", real).replace("<base>", base);
    assert.ok((await named(at, url)).endsWith(suffix(path((windows ? c.windows : undefined) ?? c.name))), `${c.url} from ${c.root}`);
    // Windows' names by the rule itself on every system.
    assert.equal(sqliteName(url, at, true), path(c.windows ?? c.name), `${c.url} from ${c.root}, as Windows names it`);
  }
  // Windows spells one directory more ways yet: in any case, and by its short name, as the system's temporary directory may be.
  if (windows) {
    // A path that names a drive alone is the project's, where that is the project's drive.
    assert.equal(sqlitePath("sqlite:C:app.db", "C:\\proj"), "C:\\proj\\app.db");
    for (const at of [real[0]!.toLowerCase() + real.slice(1), real.toUpperCase(), join(tmpdir(), relative(realpathSync.native(tmpdir()), real))]) {
      assert.ok((await named(at, "file:./app.db")).endsWith(suffix(join(real, "app.db"))), at);
      assert.ok((await named(at, "file:../shared.db")).endsWith(suffix(join(base, "b", "shared.db"))), `beside ${at}`);
    }
  }
});
