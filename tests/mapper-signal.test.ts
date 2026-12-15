import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import fs, { linkSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { syncBuiltinESMExports } from "node:module";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { isNetworkPath, localMapperSignal, mapperSignal, recordWritable, watchedPath } from "../src/mapper-signal.ts";

test("a bounded signal bank retains live paths across close and collision", () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-signal-test-"));
  try {
    const prefix = join(root, "project");
    const leases = Array.from({ length: 17 }, () => mapperSignal(prefix, "same handle"));
    assert.equal(new Set(leases.map((lease) => lease.path)).size, 16);
    assert.equal(readdirSync(root).length, 0);
    for (const lease of leases) lease.notify();
    assert.equal(readdirSync(root).length, 16);
    const shared = leases.at(-1)!;
    const earlier = leases.find((lease) => lease !== shared && lease.path === shared.path)!;
    const before = readFileSync(shared.path, "utf8");
    earlier.close();
    assert.equal(readFileSync(shared.path, "utf8"), before);
    shared.notify();
    assert.notEqual(readFileSync(shared.path, "utf8"), before);
    for (const lease of leases.filter((lease) => lease !== earlier)) lease.close();
    assert.equal(readdirSync(root).length, 16);
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("a reopened handle moves off its previous signal", () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-signal-rotate-"));
  try {
    const first = mapperSignal(join(root, "project"), "handle");
    first.close();
    const second = mapperSignal(join(root, "project"), "handle");
    try { assert.notEqual(second.path, first.path); } finally { second.close(); }
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("exhausted record probes disable record reuse without removing another probe", () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-signal-probe-"));
  const record = join(root, "record");
  try {
    for (let i = 0; i < 16; i++) writeFileSync(`${record}.${i}.probe`, "in use");
    assert.equal(recordWritable(record), false);
    assert.equal(readdirSync(root).length, 16);
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("a signal never writes through a symlink", { skip: process.platform === "win32" ? "Windows requires file-symlink privilege" : false }, () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-signal-link-"));
  const target = join(root, "target");
  writeFileSync(target, "unchanged");
  try {
    for (let i = 0; i < 16; i++) symlinkSync(target, join(root, `project.${i}.signal`), "file");
    assert.throws(() => mapperSignal(join(root, "project"), "same handle"));
    assert.equal(readFileSync(target, "utf8"), "unchanged");
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("a signal never overwrites a hard-linked file", () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-signal-hardlink-"));
  const target = join(root, "target");
  writeFileSync(target, "unchanged");
  try {
    for (let i = 0; i < 16; i++) linkSync(target, join(root, `project.${i}.signal`));
    assert.throws(() => mapperSignal(join(root, "project"), "same handle"));
    assert.equal(readFileSync(target, "utf8"), "unchanged");
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("a signal linked after acquisition does not overwrite the other name", () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-signal-live-link-"));
  try {
    const lease = mapperSignal(join(root, "project"), "handle");
    try {
      lease.notify();
      const backup = join(root, "backup");
      linkSync(lease.path, backup);
      const before = readFileSync(backup, "utf8");
      lease.notify();
      assert.equal(readFileSync(backup, "utf8"), before);
    } finally { lease.close(); }
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("abrupt mapper exits cannot accumulate new signal files", async () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-signal-exit-"));
  const source = new URL("../src/mapper-signal.ts", import.meta.url).href;
  const script = `import { mapperSignal } from ${JSON.stringify(source)}; mapperSignal(process.argv[1], "project").notify(); console.log("ready"); setInterval(() => {}, 1000);`;
  try {
    for (let i = 0; i < 24; i++) {
      const child = spawn(process.execPath, ["--input-type=module", "-e", script, join(root, "project")], { stdio: ["ignore", "pipe", "pipe"] });
      const closed = new Promise<void>((resolve) => child.once("close", () => resolve()));
      await new Promise<void>((resolve, reject) => {
        child.stdout.once("data", () => resolve());
        child.once("error", reject);
        child.once("exit", (code) => reject(new Error(`mapper exited before ready: ${code}`)));
      });
      child.kill("SIGKILL");
      await closed;
    }
    const files = readdirSync(root);
    assert.ok(files.length <= 16, String(files.length));
    assert.ok(files.every((file) => /^project\.\d+\.signal$/.test(file)), files.join(", "));
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("the fallback reuses a bounded private directory", () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-signal-fallback-"));
  const leases = Array.from({ length: 20 }, (_, i) => localMapperSignal(join(root, `record-${i}`), String(i), root));
  try {
    assert.ok(new Set(leases.map((lease) => lease.path)).size <= 16);
    assert.equal(readdirSync(dirname(leases[0]!.path)).length, 0);
    for (const lease of leases) lease.notify();
    assert.equal(readdirSync(dirname(leases[0]!.path)).length, 16);
    for (const lease of leases) lease.close();
    assert.equal(readdirSync(dirname(leases[0]!.path)).length, 16);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("the fallback skips a damaged bank without modifying it", () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-signal-damaged-"));
  try {
    const first = localMapperSignal("record", "handle", root);
    const bank = dirname(dirname(dirname(dirname(first.path))));
    first.close();
    rmSync(bank, { recursive: true });
    writeFileSync(bank, "do not touch");
    const second = localMapperSignal("record", "handle", root);
    try {
      second.notify();
      assert.notEqual(dirname(dirname(dirname(dirname(second.path)))), bank);
      assert.equal(readFileSync(bank, "utf8"), "do not touch");
    } finally { second.close(); }
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("the fallback skips an unwritable bank", (t) => {
  const root = mkdtempSync(join(tmpdir(), "reylo-signal-unwritable-"));
  try {
    const first = localMapperSignal("record", "handle", root);
    const dir = dirname(first.path);
    first.close();
    const open = fs.openSync;
    const mock = t.mock.method(fs, "openSync", (path: fs.PathLike, flags: fs.OpenMode, mode?: fs.Mode | null) => {
      if (String(path) === join(dir, ".probe")) {
        throw Object.assign(new Error("read only"), { code: "EACCES" });
      }
      return open(path, flags, mode);
    }).mock;
    syncBuiltinESMExports();
    try {
      const second = localMapperSignal("record", "handle", root);
      try { second.notify(); assert.notEqual(dirname(second.path), dir); assert.ok(fs.existsSync(second.path)); }
      finally { second.close(); }
    } finally { mock.restore(); syncBuiltinESMExports(); }
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("the fallback reclaims an abandoned empty probe", () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-signal-abandoned-"));
  try {
    const first = localMapperSignal("record", "handle", root);
    const dir = dirname(first.path);
    first.close();
    writeFileSync(join(dir, ".probe"), "");
    const second = localMapperSignal("record", "handle", root);
    try {
      assert.equal(dirname(second.path), dir);
      assert.equal(fs.existsSync(join(dir, ".probe")), false);
      second.notify();
      assert.ok(fs.existsSync(second.path));
    } finally { second.close(); }
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("the fallback skips a bank when its probe cannot be removed", (t) => {
  const root = mkdtempSync(join(tmpdir(), "reylo-signal-cleanup-"));
  try {
    const first = localMapperSignal("record", "handle", root);
    const dir = dirname(first.path);
    first.close();
    const unlink = fs.unlinkSync;
    const mock = t.mock.method(fs, "unlinkSync", (path: fs.PathLike) => {
      if (String(path) === join(dir, ".probe")) throw Object.assign(new Error("denied"), { code: "EACCES" });
      return unlink(path);
    }).mock;
    syncBuiltinESMExports();
    try {
      const next = localMapperSignal("record", "handle", root);
      try { assert.notEqual(dirname(next.path), dir); next.notify(); assert.ok(fs.existsSync(next.path)); }
      finally { next.close(); }
    } finally { mock.restore(); syncBuiltinESMExports(); }
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("the fallback does not remove a nonempty probe", () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-signal-probe-data-"));
  try {
    const first = localMapperSignal("record", "handle", root);
    const dir = dirname(first.path);
    first.close();
    const probe = join(dir, ".probe");
    writeFileSync(probe, "keep");
    const second = localMapperSignal("record", "handle", root);
    try { assert.notEqual(dirname(second.path), dir); assert.equal(readFileSync(probe, "utf8"), "keep"); }
    finally { second.close(); }
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("a deleted fallback bank is recreated private and remains reusable", () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-signal-recreate-"));
  try {
    const first = localMapperSignal("record", "handle", root);
    const dir = dirname(first.path);
    const bank = dirname(dirname(dirname(dir)));
    try {
      rmSync(bank, { recursive: true });
      first.notify();
      assert.ok(fs.existsSync(first.path));
      const second = localMapperSignal("record", "handle", root);
      try { assert.equal(dirname(second.path), dir); } finally { second.close(); }
    } finally { first.close(); }
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("a signal's directory is named as TypeScript's watcher names it", (t) => {
  // TypeScript reads no path Windows may reach over the network, and resolves none.
  for (const path of ["\\\\server\\share\\x", "//server/share/x", "\\\\?\\C:\\x", "//./pipe/x", "\\??\\C:\\x", "/??"]) {
    assert.ok(isNetworkPath(path), path);
    assert.equal(watchedPath(path), path);
  }
  for (const path of ["C:\\x", "C:/x", "/tmp/x", "\\x", "/?/x", "/??x"]) assert.ok(!isNetworkPath(path), path);
  const root = mkdtempSync(join(tmpdir(), "reylo-signal-watched-"));
  const drives: string[] = [];
  try {
    const real = realpathSync.native(root);
    mkdirSync(join(root, "target"));
    // A link to the directory, a junction on Windows: its target, by its real path.
    symlinkSync(join(root, "target"), join(root, "link"), process.platform === "win32" ? "junction" : "dir");
    assert.equal(watchedPath(join(root, "link")), join(real, "target"));
    // A directory that is not there stays as written.
    assert.equal(watchedPath(join(root, "missing")), join(root, "missing"));
    if (process.platform !== "win32") return;
    // The temporary directory by its long name, the final path of the open directory, where the
    // environment names it by an 8.3 short one (RUNNER~1 on a runner).
    assert.equal(watchedPath(tmpdir()), realpathSync.native(tmpdir()));
    assert.ok(!/~\d/.test(watchedPath(tmpdir())), watchedPath(tmpdir()));
    // A subst drive: its own volume's path, as TypeScript resolves it.
    for (const letter of "QRSTUVWXYZ") {
      if (spawnSync("subst", [`${letter}:`, join(root, "target")], { encoding: "utf8" }).status !== 0) continue;
      drives.push(letter);
      assert.equal(watchedPath(`${letter}:\\`), join(real, "target"));
      break;
    }
    assert.ok(drives.length, "no drive letter was free for subst");
    // A drive mapped to a share stays as written, as TypeScript keeps it: its real path is the share.
    const share = `\\\\localhost\\${real.slice(0, 1)}$${real.slice(2)}`;
    for (const letter of "PONMLKJIHG") {
      if (spawnSync("net", ["use", `${letter}:`, share], { encoding: "utf8" }).status !== 0) continue;
      drives.push(`net ${letter}`);
      assert.equal(watchedPath(`${letter}:\\target`), `${letter}:\\target`);
      break;
    }
    if (!drives.some((drive) => drive.startsWith("net "))) t.diagnostic(`no drive could be mapped to ${share}`);
  } finally {
    for (const drive of drives) {
      if (drive.startsWith("net ")) spawnSync("net", ["use", `${drive.slice(4)}:`, "/delete", "/y"]);
      else spawnSync("subst", [`${drive}:`, "/D"]);
    }
    rmSync(root, { recursive: true, force: true });
  }
});
