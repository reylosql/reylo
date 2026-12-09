import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { rpc } from "./helpers.ts";

// The tests' JSON-RPC client (the content mapper's and the language server's) fails a request its
// child leaves unanswered, naming why, and ends the child whatever state it is in, so a server that
// dies or stops answering fails its test rather than holding the run until the job's timeout.

const child = (script: string) => spawn(process.execPath, ["-e", script], { stdio: ["pipe", "pipe", "pipe"] });

test("a request to a child that exits fails with its exit code and the end of its stderr, and so does one sent after", async () => {
  const server = rpc("the server", child("process.stderr.write('out of memory\\n'); setTimeout(() => process.exit(3), 100)"));
  await assert.rejects(server.request("initialize", {}), /^Error: the server exited \(code 3\) before it answered initialize; its stderr ended:\nout of memory$/);
  await assert.rejects(server.request("hover", {}), /^Error: the server had exited before hover was sent/);
  assert.ok(server.failed());
  await server.end();
});

test("a request a child never answers fails at the timeout, and ending the child kills it when it ignores its stdin closing", async (t) => {
  const silent = child("setInterval(() => {}, 1000)");
  // Killed whatever the client under test does, so a regression fails this test rather than holding the run.
  t.after(() => silent.kill());
  const server = rpc("the server", silent, { timeout: 200 });
  await assert.rejects(server.request("shutdown", undefined), /^Error: the server answered no shutdown within 200 ms$/);
  assert.ok(server.failed());
  await server.end();
  assert.notEqual(silent.exitCode ?? silent.signalCode, null, "the child is gone");
});
