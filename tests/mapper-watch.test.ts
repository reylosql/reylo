import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, statSync, symlinkSync, writeFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import fs from "node:fs";
import module from "node:module";
import path from "node:path";
import url from "node:url";
import { fileURLToPath, pathToFileURL } from "node:url";
import { languageServer, removeFixture, ROOT } from "./helpers.ts";

// An edit to a project's files reaches the type check two ways: TypeScript watches the files under
// the tsconfig's directory that the content mapper names, and the mapper watches every project's
// files and candidates itself and writes its signal, which TypeScript also watches
// (src/mapper-server.ts). Each scenario holds a host to this: an edit that changes what a query
// types as must change the errors the host reports, well before the mapper's 30 s sweep.
//
// The tree: a SQLite package at the root, whose database types `users.id` as an integer, imports
// a query of a Go module, svc, whose database types it as text and whose other.db as an integer.
// `a` is wrong where the root's query types the id as text; `b` where svc's types it as an integer.

const MAIN = [
  `import { type Row } from "./q/get_user.sql";`,
  `import { type Row as SvcRow } from "./svc/q/get_user.sql";`,
  `declare const own: Row;`,
  `declare const svc: SvcRow;`,
  `export const a: number = own.id;`,
  `export const b: string = svc.id;`,
  ``,
].join("\n");
const A = `Type 'Id<string, "main.users.id">' is not assignable to type 'number'.`;
const B = `Type 'Id<number, "main.users.id">' is not assignable to type 'string'.`;
// Short of the mapper's 30 s sweep, so that an edit only the sweep notices fails.
const DEADLINE = 15_000;

/** A tree in a directory of its own, beside `outside`, a directory no project holds. */
function tree(include = ["main.ts"]): { root: string; outside: string; remove: () => void } {
  // The real path in full, which the compiler is started in: the content mapper names the record and
  // the project files by the name TypeScript gives the tsconfig, and build mode drops a watched file's
  // events under any name but its real one, which a Windows runner's temporary directory is not
  // (RUNNER~1). The fallback signal lives there by that short name all the same.
  const parent = realpathSync.native(mkdtempSync(join(tmpdir(), "reylo-watch-inputs-")));
  const root = join(parent, "app");
  const outside = join(parent, "outside");
  const files: Record<string, string> = {
    "package.json": `{ "type": "module" }`,
    ".env": "DATABASE_URL=file:./app.db\n",
    ".reylo.yaml": "{}\n",
    "q/get_user.sql": "select id from users where id = :id\n",
    "svc/go.mod": "module example.com/svc\n",
    "svc/.env": "DATABASE_URL=file:./svc.db\n",
    "svc/.reylo.yaml": "{}\n",
    "svc/q/get_user.sql": "select id from users where id = :id\n",
    "main.ts": MAIN,
  };
  for (const [name, text] of Object.entries(files)) {
    mkdirSync(join(root, name, ".."), { recursive: true });
    writeFileSync(join(root, name), text);
  }
  mkdirSync(outside);
  mkdirSync(join(root, "node_modules"));
  symlinkSync(ROOT, join(root, "node_modules", "reylo"));
  const compilerOptions = { target: "esnext", module: "nodenext", lib: ["esnext"], types: [], strict: true, noEmit: true, skipLibCheck: true, allowImportingTsExtensions: true };
  writeFileSync(join(root, "tsconfig.json"), JSON.stringify({ compilerOptions, contentMappers: [{ package: "reylo" }], include }));
  for (const [db, type] of [["app.db", "integer"], ["svc/svc.db", "text"], ["svc/other.db", "integer"]]) {
    const handle = new DatabaseSync(join(root, db!));
    handle.exec(`create table users (id ${type} primary key)`);
    handle.close();
  }
  return { root, outside, remove: () => removeFixture(parent) };
}

type Host = {
  /** Waits until the host reports exactly `errors` (messages, in any order); a compiler says after how many compiles. */
  settle(errors: string[]): Promise<number | void>;
  /** How many changes the host has taken in so far: compiles started, or notifications the editor sent. */
  taken(): number;
  close(): Promise<void>;
};

type Compiler = Host & {
  settle(errors: string[]): Promise<number>;
  /** Holds the compiler to having started no compile since the last one `settle` read, for 2.5 s. */
  quiet(): Promise<void>;
};

/** `tsc --watch`, or with `build` `tsc --build --watch`, in `env`: each compile's errors, read from its output. */
async function tscWatch(root: string, build = false, env: Record<string, string> = {}): Promise<Compiler> {
  const { default: getExePath } = await import(pathToFileURL(join(ROOT, "node_modules/typescript/lib/getExePath.js")).href);
  const compiler = getExePath({ fs, module, path, url });
  const child = spawn(compiler, [build ? "-b" : "-p", "tsconfig.json", "--runExternalCode", "--watch", "--preserveWatchOutput", "--pretty", "false"], { cwd: root, env: { ...process.env, ...env, TS_WATCH_DEBUG: "1" }, stdio: ["ignore", "pipe", "pipe"] });
  const closed = new Promise<void>((resolve) => child.once("close", () => resolve()));
  let output = "";
  let history = "";
  child.stdout.on("data", (data) => { output += data; history += data; });
  child.stderr.on("data", (data) => { output += data; history += data; });
  return {
    async settle(errors) {
      const want = JSON.stringify([...errors].sort());
      const deadline = Date.now() + DEADLINE;
      for (let compiles = 0; ; ) {
        // One compile at a time, so that a later one is never read before an earlier one.
        const found = /Found \d+ errors?\./.exec(output);
        if (found) {
          compiles++;
          const compile = output.slice(0, found.index);
          output = output.slice(found.index + found[0].length);
          const reported = compile.split(/\r?\n/).map((line) => /error \w+: (.*)$/.exec(line)?.[1]).filter((message) => message !== undefined);
          if (JSON.stringify(reported.sort()) === want) return compiles;
          continue;
        }
        if (child.exitCode !== null || Date.now() >= deadline) assert.fail(`watch did not report ${want}: ${history}`);
        await new Promise((resolve) => setTimeout(resolve, 50));
      }
    },
    async quiet() {
      await new Promise((resolve) => setTimeout(resolve, 2500));
      assert.doesNotMatch(output, /File change detected|Starting incremental compilation/, history);
    },
    taken: () => history.match(/File change detected/g)?.length ?? 0,
    async close() {
      // The compiler starts the mapper, which starts the engine. On Windows a direct kill leaves
      // those descendants holding the test database open.
      if (child.exitCode === null && child.signalCode === null && process.platform === "win32" && child.pid) {
        const stopped = spawnSync("taskkill", ["/pid", String(child.pid), "/t", "/f"], { encoding: "utf8" });
        if (stopped.status !== 0) child.kill();
      } else if (child.exitCode === null && child.signalCode === null) child.kill();
      await closed;
    },
  };
}

/** A path as the server names it: real, with forward slashes, and on Windows in one case. */
function canonical(file: string): string {
  // The nearest directory that exists, as its links and short names resolve, and the rest as written.
  let dir = path.resolve(file);
  const rest: string[] = [];
  for (;;) {
    try { dir = realpathSync.native(dir); break; } catch {}
    if (dirname(dir) === dir) break;
    rest.unshift(basename(dir));
    dir = dirname(dir);
  }
  const real = join(dir, ...rest).split(path.sep).join("/").replace(/\/$/, "");
  return process.platform === "win32" ? real.toLowerCase() : real;
}

/**
 * The language server, with an editor's watcher: it reports a change to a file only where the server
 * asked for one, by the file's own path or a directory's `**\/*`, as a client holding the server's
 * registrations does. `files` are the files the editor looks at.
 */
async function editor(root: string, files: () => string[]): Promise<Host> {
  const main = join(root, "main.ts");
  const uri = pathToFileURL(main).href;
  const lsp = languageServer(root);
  await lsp.request("initialize", { processId: process.pid, rootUri: pathToFileURL(root).href, capabilities: { textDocument: { diagnostic: {} } }, initializationOptions: { runExternalCode: true } });
  lsp.notify("initialized", {});
  lsp.notify("textDocument/didOpen", { textDocument: { uri, languageId: "typescript", version: 1, text: MAIN } });
  const watched = (file: string) => lsp.watchers().some(({ globPattern }) => {
    const pattern = typeof globPattern === "string" ? globPattern : globPattern.pattern;
    const base = typeof globPattern === "string" ? "" : fileURLToPath(typeof globPattern.baseUri === "string" ? globPattern.baseUri : globPattern.baseUri.uri);
    if (pattern === "**/*" && base) return file.startsWith(canonical(base) + "/");
    if (pattern.endsWith("/**/*")) return file.startsWith(canonical(pattern.slice(0, -"/**/*".length)) + "/");
    return !/[*?[{]/.test(pattern) && file === canonical(pattern);
  });
  // What each file held when the editor last looked; undefined where it was absent. The editor looks
  // every 50 ms, as a watcher reports a change while nothing else happens, and counts what it sent.
  const seen = new Map<string, string | undefined>();
  let notified = 0;
  const look = () => {
    const changes: { uri: string; type: number }[] = [];
    for (const file of files()) {
      let text: string | undefined;
      try { text = statSync(file).isFile() ? readFileSync(file, "utf8") : undefined; } catch {}
      const before = seen.get(file);
      seen.set(file, text);
      if (before === text || !watched(canonical(file))) continue;
      // Reported by its real path, the name the server asked to watch it by.
      let named = file;
      try { named = join(realpathSync.native(dirname(file)), basename(file)); } catch {}
      changes.push({ uri: pathToFileURL(named).href, type: before === undefined ? 1 : text === undefined ? 3 : 2 });
    }
    if (changes.length) { lsp.notify("workspace/didChangeWatchedFiles", { changes }); notified++; }
  };
  look();
  const watcher = setInterval(look, 50);
  let last: string[] = [];
  return {
    async settle(errors) {
      const want = JSON.stringify([...errors].sort());
      for (const deadline = Date.now() + DEADLINE; Date.now() < deadline; ) {
        look();
        // A request the server failed resolves to nothing (`languageServer`), which is no report of no errors.
        const report = await lsp.request("textDocument/diagnostic", { textDocument: { uri } });
        if (!Array.isArray(report?.items)) { last = [`no report: ${JSON.stringify(report)}`]; continue; }
        last = report.items.map((d: { message: string }) => d.message);
        if (JSON.stringify([...last].sort()) === want) return;
        await new Promise((resolve) => setTimeout(resolve, 200));
      }
      assert.fail(`the language server did not report ${want}, but ${JSON.stringify(last)}`);
    },
    taken: () => notified,
    close: () => { clearInterval(watcher); return lsp.close(); },
  };
}

/** Every file under `dir`, but in node_modules. */
function walk(dir: string, out: string[] = []): string[] {
  let entries: fs.Dirent[] = [];
  try { entries = readdirSync(dir, { withFileTypes: true }); } catch {}
  for (const entry of entries) {
    if (entry.name === "node_modules") continue;
    if (entry.isDirectory()) walk(join(dir, entry.name), out);
    else out.push(join(dir, entry.name));
  }
  return out;
}

/** Where the mapper writes the signals of a tsconfig whose cache it cannot write (src/mapper-signal.ts). */
function fallbackSignals(): string[] {
  return readdirSync(realpathSync(tmpdir())).filter((name) => name.startsWith("reylo-mapper-")).map((name) => join(realpathSync(tmpdir()), name, "shared", "watch", "input"));
}

/**
 * The hosts that read the mapper's watched files. The editor looks at every file of the tree and
 * beside it, at the signals, and at files once seen that are gone, so that it can report a deletion.
 */
const hosts: Record<string, (root: string, outside: string) => Promise<Host>> = {
  "tsc --watch": (root) => tscWatch(root),
  "tsc --build --watch": (root) => tscWatch(root, true),
  "the language server": (root, outside) => {
    const known = new Set<string>();
    return editor(root, () => {
      for (const file of [...walk(root), ...walk(outside), ...fallbackSignals().flatMap((dir) => walk(dir))]) known.add(file);
      return [...known];
    });
  },
};

for (const [name, open] of Object.entries(hosts)) {
  test(`${name} checks again after each edit to a project's files and env files, in its own project and another, and to env files the project file names`, async () => {
    // Closing a directory watch can hang tsc on Windows (microsoft/TypeScript#65872).
    // Keep shared watched when svc switches to outside. The glob adds no source files.
    const { root, outside, remove } = process.platform === "win32" ? tree(["main.ts", "shared/*.ts"]) : tree();
    const host = await open(root, outside);
    const write = (file: string, text: string) => writeFileSync(join(root, file), text);
    try {
      await host.settle([]);
      // Another project's env files: an edit, a new .env.local that takes precedence, its removal.
      write("svc/.env", "DATABASE_URL=file:./other.db\n");
      await host.settle([B]);
      write("svc/.env.local", "DATABASE_URL=file:./svc.db\n");
      await host.settle([]);
      rmSync(join(root, "svc/.env.local"));
      await host.settle([B]);
      write("svc/.env", "DATABASE_URL=file:./svc.db\n");
      await host.settle([]);
      // Its project file: removed, svc's query is the root project's; created, its own again.
      rmSync(join(root, "svc/.reylo.yaml"));
      await host.settle([B]);
      write("svc/.reylo.yaml", "{}\n");
      await host.settle([]);
      // Env files the project file names: one in the tsconfig's directory, outside the project, and
      // one outside the tsconfig's directory.
      mkdirSync(join(root, "shared"));
      write("shared/svc.env", "DATABASE_URL=file:./other.db\n");
      write("svc/.reylo.yaml", "env: [../shared/svc.env]\n");
      await host.settle([B]);
      write("shared/svc.env", "DATABASE_URL=file:./svc.db\n");
      await host.settle([]);
      writeFileSync(join(outside, "svc.env"), "DATABASE_URL=file:./other.db\n");
      write("svc/.reylo.yaml", "env: [../../outside/svc.env]\n");
      await host.settle([B]);
      writeFileSync(join(outside, "svc.env"), "DATABASE_URL=file:./svc.db\n");
      await host.settle([]);
      rmSync(join(outside, "svc.env"));
      write("svc/.reylo.yaml", "{}\n");
      await host.settle([]);
      // The tsconfig's own project: its env files and its project file.
      write(".env", "DATABASE_URL=file:./svc/svc.db\n");
      await host.settle([A]);
      write(".env.local", "DATABASE_URL=file:./app.db\n");
      await host.settle([]);
      rmSync(join(root, ".env.local"));
      await host.settle([A]);
      write(".env", "DATABASE_URL=file:./app.db\n");
      await host.settle([]);
      write(".env.alt", "DATABASE_URL=file:./svc/svc.db\n");
      write(".reylo.yaml", "env: [.env.alt]\n");
      await host.settle([A]);
      write(".reylo.yaml", "{}\n");
      await host.settle([]);
    } finally {
      await host.close();
      remove();
    }
  });

  test(`${name} checks again after an edit to an env file when the cache cannot be written`, async () => {
    const { root, outside, remove } = tree();
    // svc reads an env file outside the tsconfig's directory, which only the mapper watches.
    writeFileSync(join(outside, "svc.env"), "DATABASE_URL=file:./svc.db\n");
    writeFileSync(join(root, "svc/.reylo.yaml"), "env: [../../outside/svc.env]\n");
    // A file where the cache would be: the mapper signals through its private fallback.
    mkdirSync(join(root, "reylo"));
    writeFileSync(join(root, "reylo", ".cache"), "");
    const host = await open(root, outside);
    try {
      await host.settle([]);
      writeFileSync(join(outside, "svc.env"), "DATABASE_URL=file:./other.db\n");
      await host.settle([B]);
      writeFileSync(join(outside, "svc.env"), "DATABASE_URL=file:./svc.db\n");
      await host.settle([]);
      writeFileSync(join(root, ".env"), "DATABASE_URL=file:./svc/svc.db\n");
      await host.settle([A]);
      writeFileSync(join(outside, "svc.env"), "DATABASE_URL=file:./other.db\n");
      await host.settle([A, B]);
    } finally {
      await host.close();
      remove();
    }
  });

  test(`${name} ends on the last of two edits, whenever the second lands while the first is being opened again`, async () => {
    const { root, outside, remove } = tree();
    const host = await open(root, outside);
    try {
      await host.settle([]);
      // svc's own .env, which TypeScript watches once the first reopen names it, then the root's,
      // which it watches from the start. In each, one round's second edit waits until the host has
      // taken in the first (a compile started, the editor's notification sent), so that it lands
      // while the first is being opened again.
      const rounds = [
        [join(root, "svc/.env"), "svc", "other", B, [0, 600, "taken"]],
        [join(root, ".env"), "app", "svc/svc", A, [0, 600, "taken"]],
      ] as const;
      for (const [file, own, other, error, gaps] of rounds) {
        let wrong = false;
        for (const gap of gaps) {
          // The first edit changes no type; the second does, or undoes the round before.
          const taken = host.taken();
          writeFileSync(file, `DATABASE_URL=file:./${wrong ? other : own}.db\n# ${gap}\n`);
          if (gap === "taken") {
            for (let i = 0; host.taken() === taken; i++) {
              assert.ok(i < DEADLINE / 20, `${name} took in no change after the first edit to ${file}`);
              await new Promise((resolve) => setTimeout(resolve, 20));
            }
          } else await new Promise((resolve) => setTimeout(resolve, gap));
          wrong = !wrong;
          writeFileSync(file, `DATABASE_URL=file:./${wrong ? other : own}.db\n`);
          await host.settle(wrong ? [error] : []);
        }
        if (wrong) { writeFileSync(file, `DATABASE_URL=file:./${own}.db\n`); await host.settle([]); }
      }
    } finally {
      await host.close();
      remove();
    }
  });
}

// TypeScript's own watch is left out here: removing the cache removes the record, so the next opening
// no longer names svc's files, and on Windows closing tsc's watch on svc's reylo directory, which is
// being written to, can hang its watch loop, which then checks no later edit.
test("the language server checks again after an edit to an env file when the cache is removed while watching", async () => {
  const { root, outside, remove } = tree();
  // svc reads an env file outside the tsconfig's directory, which only the mapper watches.
  writeFileSync(join(outside, "svc.env"), "DATABASE_URL=file:./svc.db\n");
  writeFileSync(join(root, "svc/.reylo.yaml"), "env: [../../outside/svc.env]\n");
  // The editor reports the root's .env and the mapper's signals alone, not the record the mapper
  // writes again once the cache is gone, so an edit to svc's env file reaches the server only
  // through the signal.
  const signals = () => [join(root, "reylo", ".cache", "type-check"), ...fallbackSignals()].flatMap((dir) => walk(dir)).filter((file) => file.endsWith(".signal"));
  const host = await editor(root, () => [join(root, ".env"), ...signals()]);
  try {
    await host.settle([]);
    writeFileSync(join(outside, "svc.env"), "DATABASE_URL=file:./other.db\n");
    await host.settle([B]);
    rmSync(join(root, "reylo", ".cache"), { recursive: true });
    writeFileSync(join(outside, "svc.env"), "DATABASE_URL=file:./svc.db\n");
    await host.settle([]);
    writeFileSync(join(root, ".env"), "DATABASE_URL=file:./svc/svc.db\n");
    await host.settle([A]);
    writeFileSync(join(outside, "svc.env"), "DATABASE_URL=file:./other.db\n");
    await host.settle([A, B]);
  } finally {
    await host.close();
    remove();
  }
});

for (const build of [false, true]) test(`${build ? "tsc --build --watch" : "tsc --watch"} compiles once for an edit only the mapper reports, and the mapper writes no signal for one it reports itself`, async () => {
  const { root, remove } = tree();
  const host = await tscWatch(root, build);
  const signals = () => Object.fromEntries(readdirSync(join(root, "reylo/.cache/type-check")).filter((name) => name.endsWith(".signal")).map((name) => [name, readFileSync(join(root, "reylo/.cache/type-check", name), "utf8")]));
  try {
    await host.settle([]);
    await host.quiet();
    // svc's env file, which this first opening knows only through the mapper: every event TypeScript
    // has of the edit is read before the signal's reopen names the file to it, so none compiles again.
    writeFileSync(join(root, "svc/.env"), "DATABASE_URL=file:./other.db\n");
    assert.equal(await host.settle([B]), 1);
    await host.quiet();
    // The same file, which TypeScript now watches, and the root's, which it has watched from the
    // start: TypeScript opens the tsconfig again itself, which cancels the signal. (Whether it compiles
    // once is its own watch's business: FSEvents can report one write as two events.)
    for (const [file, text, errors] of [["svc/.env", "DATABASE_URL=file:./svc.db\n", []], [".env", "DATABASE_URL=file:./svc/svc.db\n", [A]]] as const) {
      const before = signals();
      writeFileSync(join(root, file), text);
      await host.settle([...errors]);
      await new Promise((resolve) => setTimeout(resolve, 2500));
      assert.deepEqual(signals(), before);
    }
  } finally {
    await host.close();
    remove();
  }
});

test("tsc --build --watch sees the mapper's fallback signal however its temporary directory is named", async () => {
  // Build mode watches a file's real directory and drops its events under any other name, so the
  // signal must be named by its real path: through a link (a junction on Windows), and on Windows on a
  // subst drive. The temporary directory a Windows runner names by an 8.3 short name is the case above.
  const base = mkdtempSync(join(tmpdir(), "reylo-watch-temps-"));
  const target = join(base, "target");
  mkdirSync(target);
  symlinkSync(target, join(base, "link"), process.platform === "win32" ? "junction" : "dir");
  const temps = [join(base, "link")];
  let drive: string | undefined;
  if (process.platform === "win32") {
    for (const letter of "QRSTUVWXYZ") if (spawnSync("subst", [`${letter}:`, target]).status === 0) { drive = letter; break; }
    assert.ok(drive, "no drive letter was free for subst");
    temps.push(`${drive}:\\`);
  }
  try {
    for (const temp of temps) {
      const { root, outside, remove } = tree();
      // svc reads an env file outside the tsconfig's directory, which only the mapper watches, and the
      // cache cannot be written, so the mapper signals through the temporary directory.
      writeFileSync(join(outside, "svc.env"), "DATABASE_URL=file:./svc.db\n");
      writeFileSync(join(root, "svc/.reylo.yaml"), "env: [../../outside/svc.env]\n");
      mkdirSync(join(root, "reylo"));
      writeFileSync(join(root, "reylo", ".cache"), "");
      const host = await tscWatch(root, true, { TEMP: temp, TMP: temp, TMPDIR: temp });
      try {
        await host.settle([]);
        writeFileSync(join(outside, "svc.env"), "DATABASE_URL=file:./other.db\n");
        await host.settle([B]);
        // The signal went through that temporary directory, whose real one is the target.
        assert.ok(readdirSync(target).some((name) => name.startsWith("reylo-mapper-")), readdirSync(target).join(", "));
        writeFileSync(join(outside, "svc.env"), "DATABASE_URL=file:./svc.db\n");
        await host.settle([]);
      } finally {
        await host.close();
        remove();
      }
    }
  } finally {
    if (drive) spawnSync("subst", [`${drive}:`, "/D"]);
    rmSync(base, { recursive: true, force: true });
  }
});
