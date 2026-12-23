import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { accept, buildEnvironment, currentBatch, finishBuild, observe, observeVersion, snapshotEnvironment, type BuildInputs } from "../src/build-inputs.ts";

test("different reads of one input invalidate the module snapshot", async () => {
  const inputs: BuildInputs = new Map();
  observeVersion(inputs, "/not-read", "first");
  observeVersion(inputs, "/not-read", "second");
  assert.equal(await currentBatch(inputs), false);
  const build = {};
  assert.equal(accept(build, inputs), false);
  assert.equal(finishBuild(build), false);
});

test("a build rechecks its modules' file versions at its end", () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-build-check-"));
  const file = join(root, ".env");
  try {
    writeFileSync(file, "first\n");
    const build = {}, inputs: BuildInputs = new Map();
    observe(inputs, file);
    assert.ok(accept(build, inputs));
    assert.ok(finishBuild(build));
    writeFileSync(file, "second value\n");
    assert.equal(finishBuild(build), false);
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("a load rechecks the file versions it observed", async () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-load-check-"));
  const file = join(root, ".env");
  try {
    writeFileSync(file, "first\n");
    const inputs: BuildInputs = new Map();
    observe(inputs, file);
    assert.ok(await currentBatch(inputs));
    writeFileSync(file, "second value\n");
    assert.equal(await currentBatch(inputs), false);
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("concurrent loads recheck a file they share after the last of them asks", async () => {
  const root = mkdtempSync(join(tmpdir(), "reylo-batch-check-"));
  const file = join(root, ".env");
  try {
    writeFileSync(file, "first\n");
    const first: BuildInputs = new Map(), second: BuildInputs = new Map();
    observe(first, file);
    observe(second, file);
    const checked = currentBatch(first);
    writeFileSync(file, "second value\n");
    assert.deepEqual(await Promise.all([checked, currentBatch(second)]), [false, false]);
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("a bounded build keeps its first process environment", () => {
  const name = "REYLO_BUILD_ENV_TEST";
  const previous = process.env[name];
  try {
    process.env[name] = "first";
    const build = {};
    const first = buildEnvironment(build);
    process.env[name] = "second";
    assert.equal(buildEnvironment(build)[name], "first");
    assert.equal(buildEnvironment({})[name], "second");
    assert.equal(first[name], "first");
  } finally {
    if (previous === undefined) delete process.env[name]; else process.env[name] = previous;
  }
});

test("a Windows build keeps case-insensitive process environment lookups", () => {
  const snapshot = snapshotEnvironment({ Mixed_Name: "value" }, true);
  assert.equal(snapshot.MIXED_NAME, "value");
  assert.equal(snapshot.mixed_name, "value");
  assert.deepEqual(Object.keys(snapshot), ["Mixed_Name"]);
  if (process.platform !== "win32") return;
  const key = "REYLO_BUILD_CASE_TEST";
  const previous = process.env[key];
  try {
    process.env[key.toLowerCase()] = "value";
    const env = buildEnvironment({});
    assert.equal(env[key], "value");
    assert.equal(env[key.toLowerCase()], "value");
  } finally {
    if (previous === undefined) delete process.env[key]; else process.env[key] = previous;
  }
});
