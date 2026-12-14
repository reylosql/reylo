import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdtempSync, readFileSync, readdirSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { localMapperSignal, mapperSignal, recordWritable } from "../src/mapper-signal.ts";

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
