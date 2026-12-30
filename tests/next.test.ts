import { test } from "node:test";
import assert from "node:assert/strict";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { withReylo } from "../src/next.ts";
import { rule } from "../src/webpack.ts";

// `next build` type-checks with the project's own tsc and no --runExternalCode, so withReylo turns
// that check off and runs it with the flag in compiler.runAfterProductionCompile (src/next.ts).
const REPO = join(import.meta.dirname, "..");

type Built = {
  typescript?: { ignoreBuildErrors?: boolean; tsconfigPath?: string };
  compiler?: { runAfterProductionCompile?: (metadata: { projectDir: string; distDir: string }) => Promise<void> };
};
/** The hook withReylo leaves in the config it returns, which next build runs after the compile. */
const afterCompile = (config: Built) => (withReylo(config) as Built).compiler!.runAfterProductionCompile!;

test("withReylo adds the loader on the server for Turbopack and webpack, for .sql files and reylo's migrations, and keeps the project's config", () => {
  const seen: string[] = [];
  const config = withReylo({
    reactStrictMode: true,
    turbopack: { root: "/app", rules: { "*.md": { loaders: ["md-loader"], as: "*.js" } } },
    webpack(webpackConfig: { module: { rules: unknown[] } }, context: { isServer: boolean }) {
      seen.push(context.isServer ? "server" : "client");
      return webpackConfig;
    },
  });
  assert.equal(config.reactStrictMode, true);
  assert.equal(config.turbopack.root, "/app");
  assert.deepEqual(config.turbopack.rules, {
    "*.sql": { condition: { not: "browser" }, loaders: ["reylo/turbopack"], as: "*.js" },
    // reylo's placeholder, which takes the project's migrations.
    "embedded-migrations.js": { condition: { not: "browser" }, loaders: ["reylo/turbopack"] },
    "embedded-migrations.ts": { condition: { not: "browser" }, loaders: ["reylo/turbopack"] },
    "*.md": { loaders: ["md-loader"], as: "*.js" },
  });
  const server = config.webpack({ module: { rules: [] } }, { isServer: true });
  assert.deepEqual(server.module.rules, [rule()]);
  const client = config.webpack({ module: { rules: [] } }, { isServer: false });
  assert.deepEqual(client.module.rules, []);
  assert.deepEqual(seen, ["server", "client"]);
  // A rule of the project's own for *.sql wins.
  const own = withReylo({ turbopack: { rules: { "*.sql": { loaders: ["own"] } } } });
  assert.deepEqual(own.turbopack.rules["*.sql"], { loaders: ["own"] });
});

// Next builds from any directory and Turbopack's root can be the workspace's, so the option is an
// absolute path, which reaches both loaders as it is.
test("withReylo hands its project option to the loader that fills reylo's placeholder, under Turbopack and webpack, and takes an absolute path alone", () => {
  const project = join(tmpdir(), "db");
  const config = withReylo({}, { project }) as { turbopack: { rules: Record<string, unknown> }; webpack(config: { module: { rules: unknown[] } }, context: { isServer: boolean }): { module: { rules: unknown[] } } };
  for (const name of ["embedded-migrations.js", "embedded-migrations.ts"]) assert.deepEqual(config.turbopack.rules[name], { condition: { not: "browser" }, loaders: [{ loader: "reylo/turbopack", options: { project } }] });
  assert.deepEqual(config.turbopack.rules["*.sql"], { condition: { not: "browser" }, loaders: ["reylo/turbopack"], as: "*.js" });
  assert.deepEqual(config.webpack({ module: { rules: [] } }, { isServer: true }).module.rules, [rule({ project })]);
  assert.throws(() => withReylo({}, { project: "../db" }), /withReylo's project option is an absolute path, .*new URL\("\.\.\/db\/", import\.meta\.url\)/);
});

test("withReylo transpiles reylo, so that Pages Router code bundles the migrations too, unless the project keeps it external", () => {
  const transpiled = (config: { transpilePackages?: string[]; serverExternalPackages?: string[] }) => withReylo(config).transpilePackages;
  assert.deepEqual(transpiled({}), ["reylo"]);
  assert.deepEqual(transpiled({ transpilePackages: ["ui"] }), ["ui", "reylo"]);
  assert.deepEqual(transpiled({ transpilePackages: ["reylo"] }), ["reylo"]);
  assert.equal(transpiled({ serverExternalPackages: ["reylo"] }), undefined);
});

test("withReylo takes a config of Next's own keys written in place, beside the ones it reads", () => {
  // A type check: each key here is one withReylo's own type does not name.
  const config = withReylo({ reactStrictMode: true, turbopack: { root: "/app" }, typescript: { tsconfigPath: "tsconfig.json" }, compiler: { removeConsole: true } });
  assert.equal(config.reactStrictMode, true);
  assert.equal(config.turbopack.root, "/app");
  assert.equal(config.compiler.removeConsole, true);
});

test("withReylo turns Next's type check off for its own, and leaves both off where the project turned Next's off", () => {
  const config: Built = withReylo({ typescript: { tsconfigPath: "tsconfig.app.json" } });
  assert.deepEqual(config.typescript, { tsconfigPath: "tsconfig.app.json", ignoreBuildErrors: true });
  assert.equal(typeof config.compiler?.runAfterProductionCompile, "function");
  const off: Built = withReylo({ typescript: { ignoreBuildErrors: true } });
  assert.deepEqual(off.typescript, { ignoreBuildErrors: true });
  assert.equal(off.compiler, undefined);
});

/** A Next.js app's directory with a SQLite database, a query and the TypeScript 7.1 of this repository. */
function app(main: string): string {
  const root = mkdtempSync(join(tmpdir(), "reylo-next-"));
  writeFileSync(join(root, "package.json"), `{ "private": true, "type": "module" }`);
  writeFileSync(join(root, ".env"), "DATABASE_URL=file:./app.db\n");
  const db = new DatabaseSync(join(root, "app.db"));
  db.exec("create table users (id integer primary key, name text not null)");
  db.close();
  writeFileSync(join(root, "get_user.sql"), "select id, name from users where id = :id\n");
  writeFileSync(join(root, "main.ts"), main);
  writeFileSync(join(root, "next-env.d.ts"), "");
  writeFileSync(
    join(root, "tsconfig.json"),
    JSON.stringify({
      compilerOptions: { target: "esnext", module: "nodenext", types: [], strict: true, noEmit: true, skipLibCheck: true, allowImportingTsExtensions: true },
      contentMappers: [{ package: "reylo" }],
      include: ["*.ts"],
    }),
  );
  mkdirSync(join(root, "node_modules"));
  symlinkSync(REPO, join(root, "node_modules", "reylo"));
  symlinkSync(join(REPO, "node_modules", "typescript"), join(root, "node_modules", "typescript"));
  return root;
}

const ROW = `import getUser from "./get_user.sql";\ntype User = (typeof getUser)["~reylo"]["element"];\n`;

test("the type check runs the content mapper after the project's own hook, and fails on an error at its line and column", async (t) => {
  const printed = t.mock.method(console, "log", () => {});
  const order: string[] = [];
  const hook = afterCompile({
    compiler: {
      async runAfterProductionCompile() {
        order.push("project");
      },
    },
  });

  // Without --runExternalCode, `User` would be an error: the .sql import is TS2307.
  const good = app(`${ROW}export const name: User["name"] = "ada";\n`);
  await hook({ projectDir: good, distDir: join(good, ".next") });
  assert.deepEqual(order, ["project"]);
  assert.equal(printed.mock.callCount(), 0);

  const bad = app(`${ROW}export const id: User["id"] = "one";\n`);
  await assert.rejects(hook({ projectDir: bad, distDir: join(bad, ".next") }), /Failed to type check/);
  const output = printed.mock.calls.map((call) => String(call.arguments[0])).join("\n");
  assert.match(output, /main\.ts\(3,14\): error TS2322: Type 'string' is not assignable to type 'Id<number, "main\.users\.id">'\./);
});

test("on a first build the type check runs next typegen, which writes next-env.d.ts", async (t) => {
  t.mock.method(console, "log", () => {});
  const root = app(`${ROW}export const name: User["name"] = "ada";\n`);
  const next = join(root, "node_modules", "next");
  mkdirSync(join(next, "dist", "bin"), { recursive: true });
  writeFileSync(join(next, "package.json"), JSON.stringify({ name: "next", bin: { next: "./dist/bin/next" } }));
  writeFileSync(
    join(next, "dist", "bin", "next"),
    `require("node:fs").writeFileSync(require("node:path").join(process.argv[3], "next-env.d.ts"), "// " + process.argv.slice(2).join(" ") + "\\n");\n`,
  );
  rmSync(join(root, "next-env.d.ts"));
  await afterCompile({})({ projectDir: root, distDir: join(root, ".next") });
  assert.equal(readFileSync(join(root, "next-env.d.ts"), "utf8"), `// typegen ${root}\n`);
});

/** Installs a TypeScript `version` in `root` as the package `name`, its tsc.js a stand-in that exits with `code`. */
function installTypeScript(root: string, name: string, version: string, code = 0): void {
  const directory = join(root, "node_modules", name);
  mkdirSync(join(directory, "lib"), { recursive: true });
  writeFileSync(join(directory, "package.json"), JSON.stringify({ name: "typescript", version }));
  writeFileSync(join(directory, "lib", "tsc.js"), `process.exit(${code});\n`);
}

/** A project whose TypeScript is `version`, its tsc.js a stand-in that exits with `code`. */
function withTypeScript(version: string, code = 0): string {
  const root = mkdtempSync(join(tmpdir(), "reylo-next-"));
  writeFileSync(join(root, "package.json"), "{}");
  writeFileSync(join(root, "next-env.d.ts"), "");
  installTypeScript(root, "typescript", version, code);
  return root;
}

// typescript-eslint takes no TypeScript 7 as `typescript`, so a project that lints with it keeps 6
// there and has 7 as `@typescript/native`.
test("the type check runs the TypeScript 7.1 installed as @typescript/native, beside an older typescript", async (t) => {
  const printed = t.mock.method(console, "log", () => {});
  const root = app(`${ROW}export const id: User["id"] = "one";\n`);
  rmSync(join(root, "node_modules", "typescript"));
  installTypeScript(root, "typescript", "6.0.3");
  mkdirSync(join(root, "node_modules", "@typescript"));
  symlinkSync(join(REPO, "node_modules", "typescript"), join(root, "node_modules", "@typescript", "native"));
  await assert.rejects(afterCompile({})({ projectDir: root, distDir: join(root, ".next") }), /Failed to type check/);
  assert.match(String(printed.mock.calls[0]?.arguments[0]), /main\.ts\(3,14\): error TS2322/);
});

test("the type check prefers typescript where both have content mappers, and names each version where neither does", async () => {
  const both = withTypeScript("7.1.2");
  installTypeScript(both, "@typescript/native", "7.1.2", 2);
  await afterCompile({})({ projectDir: both, distDir: "" });

  const neither = withTypeScript("6.0.3");
  installTypeScript(neither, "@typescript/native", "7.0.2");
  await assert.rejects(afterCompile({})({ projectDir: neither, distDir: "" }), /the project has TypeScript 6\.0\.3 and 7\.0\.2\. To keep an older one/);
});

for (const version of ["6.0.3", "7.0.2"]) {
  test(`the type check refuses TypeScript ${version}, which has no content mappers`, async () => {
    const root = withTypeScript(version);
    rmSync(join(root, "next-env.d.ts"));
    await assert.rejects(
      afterCompile({})({ projectDir: root, distDir: join(root, ".next") }),
      new RegExp(`needs TypeScript 7\\.1 or later, whose content mappers type \\.sql imports; the project has TypeScript ${version.replaceAll(".", "\\.")}\\. To keep an older one for a tool that needs it, such as typescript-eslint, install 7\\.1 beside it:\n  npm install -D @typescript/native@npm:typescript$`),
    );
    assert.equal(existsSync(join(root, "next-env.d.ts")), false);
  });
}

// 7.1 builds before the 2026-11-12 nightly load Reylo from an entry that lists its extensions, and
// not from one that names only the package, so a failed check says which TypeScript reads that one.
for (const version of ["7.1.0-beta", "7.1.0-dev.20261111.1"]) {
  test(`the type check runs on TypeScript ${version}, and a failure names the TypeScript that reads the package's extensions`, async () => {
    await afterCompile({})({ projectDir: withTypeScript(version), distDir: "" });
    const root = withTypeScript(version, 2);
    await assert.rejects(afterCompile({})({ projectDir: root, distDir: join(root, ".next") }), (error: Error) => {
      assert.equal(
        error.message,
        `Failed to type check (tsc --runExternalCode). TypeScript ${version} loads a content mapper only from a tsconfig entry that lists its extensions, so { "package": "reylo" } types no .sql import: install TypeScript 7.1 or later.`,
      );
      return true;
    });
  });
}

for (const version of ["7.1.0-dev.20261112.1", "7.1.0", "7.1.1-rc", "7.1.2", "7.2.0-dev.20261211.1", "8.0.0"]) {
  test(`a failed check on TypeScript ${version} says only that it failed`, async () => {
    const root = withTypeScript(version, 2);
    await assert.rejects(afterCompile({})({ projectDir: root, distDir: join(root, ".next") }), /^Error: Failed to type check \(tsc --runExternalCode\)\.$/);
  });
}
