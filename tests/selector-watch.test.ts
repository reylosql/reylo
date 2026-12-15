import { test } from "node:test";
import assert from "node:assert/strict";
import fs, { mkdirSync, mkdtempSync, rmSync, writeFileSync, type FSWatcher } from "node:fs";
import { EventEmitter } from "node:events";
import { syncBuiltinESMExports } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { SelectorWatch } from "../src/selector-watch.ts";

test("selector changes survive a restarted macOS watch stream", (t) => {
  const root = mkdtempSync(join(tmpdir(), "reylo-selector-restart-"));
  const platform = Object.getOwnPropertyDescriptor(process, "platform")!;
  const watched = new Set<string>();
  const mock = t.mock.method(fs, "watch", ((path: fs.PathLike) => {
    watched.add(String(path));
    return Object.assign(new EventEmitter(), { close() {} }) as FSWatcher;
  }) as typeof fs.watch).mock;
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
  let changes = 0;
  const first = new SelectorWatch(() => { changes++; });
  const second = new SelectorWatch(() => {});
  let late: SelectorWatch | undefined;
  let nestedWatch: SelectorWatch | undefined;
  try {
    Object.defineProperty(process, "platform", { value: "darwin", configurable: true });
    syncBuiltinESMExports();
    const file = join(root, "project.yaml");
    first.add([file]);
    writeFileSync(file, "first\n");
    t.mock.timers.tick(300);
    assert.equal(changes, 1, "the initial watch is reconciled after it starts");
    t.mock.timers.tick(1000);

    writeFileSync(file, "second value\n");
    for (let i = 0; i < 8; i++) {
      const dir = join(root, String(i));
      mkdirSync(dir);
      second.add([join(dir, "project.yaml")]);
      t.mock.timers.tick(40);
    }
    assert.equal(changes, 2, "ongoing watch churn cannot defer the first recheck");
    t.mock.timers.tick(1000);

    writeFileSync(file, "third value\n");
    second.close();
    t.mock.timers.tick(300);
    assert.equal(changes, 3, "closing another watch also rechecks live selectors");

    const lead = join(root, "lead");
    mkdirSync(lead);
    first.add([join(lead, "project.yaml")]);
    late = new SelectorWatch(() => {});
    t.mock.timers.tick(850);
    const lateDir = join(root, "late");
    mkdirSync(lateDir);
    late.add([join(lateDir, "project.yaml")]);
    const clock = t.mock.method(Date, "now", () => -60_000).mock;
    t.mock.timers.tick(200);
    writeFileSync(file, "fourth value\n");
    t.mock.timers.tick(850);
    assert.equal(changes, 4, "the trailing check follows the final restart");
    clock.restore();

    const nested = join(root, "nested", "parent");
    const target = join(nested, "project.yaml");
    let nestedChanges = 0;
    nestedWatch = new SelectorWatch(() => { nestedChanges++; });
    nestedWatch.add([target]);
    mkdirSync(join(root, "nested"));
    t.mock.timers.tick(100);
    assert.ok(watched.has(join(root, "nested")), "an intermediate parent receives its own watch");
    mkdirSync(nested);
    t.mock.timers.tick(100);
    assert.ok(watched.has(nested), "a discovered parent receives its own watch");
    writeFileSync(target, "created\n");
    t.mock.timers.tick(100);
    assert.equal(nestedChanges, 1);
  } finally {
    nestedWatch?.close();
    late?.close();
    first.close();
    second.close();
    mock.restore();
    syncBuiltinESMExports();
    Object.defineProperty(process, "platform", platform);
    rmSync(root, { recursive: true, force: true });
  }
});
