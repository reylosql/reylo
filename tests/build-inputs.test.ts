import { test } from "node:test";
import assert from "node:assert/strict";
import { accept, buildEnvironment, currentBatch, finishBuild, observeVersion, snapshotEnvironment, type BuildInputs } from "../src/build-inputs.ts";

test("different reads of one input invalidate the module snapshot", async () => {
  const inputs: BuildInputs = new Map();
  observeVersion(inputs, "/not-read", "first");
  observeVersion(inputs, "/not-read", "second");
  assert.equal(await currentBatch(inputs), false);
  const build = {};
  assert.equal(accept(build, inputs), false);
  assert.equal(finishBuild(build), false);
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
