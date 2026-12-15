import { existsSync, statSync, watch, type FSWatcher } from "node:fs";
import { basename, dirname } from "node:path";

/** Watches exact selectors through their nearest existing directories, without recursive watches. */
export class SelectorWatch {
  // libuv restarts the process's shared FSEvents stream as watches come and go.
  // Recheck all selector sets after that restart, coalescing concurrent changes
  // without postponing an already scheduled check during sustained churn.
  private static readonly live = new Set<SelectorWatch>();
  private static readonly settling = new Map<number, NodeJS.Timeout>();
  private static lastRestart = 0;
  private static settle(): void {
    if (process.platform !== "darwin" || !this.live.size) return;
    this.lastRestart = Date.now();
    for (const delay of [100, 1_000]) {
      if (this.settling.has(delay)) continue;
      const check = () => {
        const remaining = delay === 1_000 ? delay - (Date.now() - this.lastRestart) : 0;
        if (remaining > 0) {
          const timer = setTimeout(check, remaining);
          timer.unref();
          this.settling.set(delay, timer);
          return;
        }
        this.settling.delete(delay);
        for (const watch of this.live) watch.reconcile();
      };
      const timer = setTimeout(check, delay);
      timer.unref();
      this.settling.set(delay, timer);
    }
  }

  private readonly inputs = new Map<string, string>();
  private readonly parentsOnly = new Set<string>();
  private readonly watchers = new Map<string, { watcher: FSWatcher; identity: string }>();
  private readonly sweep: NodeJS.Timeout;
  private closed = false;

  private readonly changed: () => void;

  constructor(changed: () => void) {
    this.changed = changed;
    SelectorWatch.live.add(this);
    this.sweep = setInterval(() => this.reconcile(), 30_000);
    this.sweep.unref();
  }

  add(paths: Iterable<string>): void {
    if (this.closed) return;
    const added: string[] = [];
    for (const path of paths) {
      this.parentsOnly.delete(path);
      for (const input of [path, dirname(path)]) {
        if (!this.inputs.has(input)) {
          this.inputs.set(input, this.stamp(input));
          if (input !== path) this.parentsOnly.add(input);
          added.push(input);
        }
      }
    }
    for (const path of added) {
      let parent = dirname(path);
      while (!existsSync(parent) && dirname(parent) !== parent) parent = dirname(parent);
      this.watchDirectory(parent);
    }
    let changed = false;
    for (const path of added) {
      const after = this.stamp(path);
      if (this.inputs.get(path) !== after) { this.inputs.set(path, after); if (!this.parentsOnly.has(path)) changed = true; }
    }
    if (changed) this.changed();
  }

  close(): void {
    this.closed = true;
    SelectorWatch.live.delete(this);
    clearInterval(this.sweep);
    for (const { watcher } of this.watchers.values()) watcher.close();
    if (this.watchers.size) SelectorWatch.settle();
    this.watchers.clear();
    if (!SelectorWatch.live.size) {
      for (const timer of SelectorWatch.settling.values()) clearTimeout(timer);
      SelectorWatch.settling.clear();
    }
  }

  private stamp(path: string): string {
    try {
      const stat = statSync(path, { throwIfNoEntry: false });
      if (!stat) return "missing";
      return stat.isDirectory() ? `directory:${stat.dev}:${stat.ino}` : `${stat.dev}:${stat.ino}:${stat.size}:${stat.mtimeMs}:${stat.ctimeMs}`;
    } catch {
      return "missing";
    }
  }

  private reconcile(): void {
    if (this.closed) return;
    const parents = new Set<string>();
    for (const path of this.inputs.keys()) {
      let parent = dirname(path);
      while (!existsSync(parent) && dirname(parent) !== parent) parent = dirname(parent);
      parents.add(parent);
    }
    for (const [dir, current] of this.watchers) {
      if (!parents.has(dir) || this.identity(dir) !== current.identity) { current.watcher.close(); this.watchers.delete(dir); SelectorWatch.settle(); }
    }
    for (const dir of parents) this.watchDirectory(dir);
    // Close the gap between the initial stat and installing the directory watch.
    this.check();
  }

  private watchDirectory(dir: string): void {
    if (this.watchers.has(dir)) return;
    try {
      const watcher = watch(dir, { persistent: false }, (_event, name) => this.event(dir, name?.toString()));
      watcher.on("error", () => { watcher.close(); this.watchers.delete(dir); SelectorWatch.settle(); this.reconcile(); });
      this.watchers.set(dir, { watcher, identity: this.identity(dir) });
      SelectorWatch.settle();
    } catch {
      // A directory can disappear while it is being watched; its parent is checked on the next event.
    }
  }

  private identity(dir: string): string {
    try { const stat = statSync(dir); return `${stat.dev}:${stat.ino}`; } catch { return "missing"; }
  }

  private event(dir: string, name: string | undefined): void {
    if (name && ![...this.inputs.keys()].some((path) => {
      let child = path;
      while (dirname(child) !== dir && dirname(child) !== child) child = dirname(child);
      return dirname(child) === dir && basename(child) === name;
    })) return;
    this.reconcile();
  }

  private check(): void {
    let changed = false;
    for (const [path, before] of this.inputs) {
      const after = this.stamp(path);
      if (before !== after) {
        this.inputs.set(path, after);
        if (!this.parentsOnly.has(path)) changed = true;
      }
    }
    if (changed) this.changed();
  }
}
