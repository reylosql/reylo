// The Vite plugin, which is also a Rollup and a Rolldown plugin: one `load` hook that turns a
// `.sql` file into its module (`src/loader.ts`). `enforce: "pre"` runs it before Vite's own
// asset handling; Rollup and Rolldown ignore the field.
//
// It resolves a relative `.sql` import itself too, before any other plugin's resolveId (`order:
// "pre"`, wherever it is listed): the Cloudflare Vite plugin (`@cloudflare/vite-plugin` 1.64) makes
// every `.sql` import in a Worker an external text module in its own resolveId, so the import never
// reached `load`, and `.run` was undefined on the string it gave (examples/cloudflare-workers).
//
// Both hooks carry a filter, so a host that reads one (Vite from 6.3, Rollup from 4.38, Rolldown) calls them only for a `.sql` id, and Rolldown makes no call into JavaScript for any other module. Each handler checks the id again for an older host, which calls it for every module.
import { existsSync, lstatSync, mkdtempSync, realpathSync, rmSync, stat, watch, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, isAbsolute, join, relative, resolve, sep } from "node:path";
import { readSqlFile } from "./sql-text.ts";
import { isPlaceholder } from "./placeholder.ts";
import { releaseConnections, tooling } from "./tooling-loader.ts";
import type { WorkspaceListing, workspaceWatch } from "./installed-drivers.ts";
import { canonical, listedChildren, stamp, type FileStamp } from "./file-stamp.ts";
import { migrationsRoot, pluginOptions, type PluginOptions } from "./plugin-options.ts";

type WorkspaceWatch = ReturnType<typeof workspaceWatch>;

/** What Vitest hands a plugin's `configureVitest`, as far as it is used here. */
type VitestContext = {
  defineCacheKeyGenerator?(generate: (module: { id: string }) => false | undefined): void;
  experimental_defineCacheKeyGenerator?(generate: (module: { id: string }) => false | undefined): void;
};

/** Whether `id` is a module the plugin makes: a `.sql` file's, or reylo's placeholder, filled with the project's migrations. A Vite id may carry a query (`?v=…`), which no file's path holds. */
function makes(id: string): boolean {
  return id.endsWith(".sql") || isPlaceholder(id.replace(/\?.*$/, ""));
}

// A selector may itself be a symlink. Its name must be the same before and after it exists.
function selector(path: string, resolved?: Map<string, string>, local?: Map<string, string>): string {
  const dir = dirname(path);
  let parent = resolved?.get(dir) ?? local?.get(dir);
  if (parent === undefined) {
    parent = canonical(dir);
    local?.set(dir, parent);
  }
  return join(parent, basename(path));
}

/** Only subdirectories can be new packages. A build writing a file here changes the directory's
 * timestamp too, and rebuilding on that would start the same build over again. */
function children(dir: string, listing: WorkspaceListing, parent?: WorkspaceListing): string | undefined {
  if (!listing.identity) return undefined;
  if (!listing.manifest && stamp(dir)?.identity !== listing.identity) {
    // Report a swap once, at the top of the replaced tree. A member's parent
    // handles its manifest under Vite's watch policy. Below it, compare names.
    const movedWithParent = parent?.identity && stamp(dirname(dir))?.identity !== parent.identity;
    if (!movedWithParent) return undefined;
  }
  return listedChildren(dir);
}

function usesPolling(options: unknown): boolean {
  return !!options && typeof options === "object" && "usePolling" in options && options.usePolling === true;
}

// Watch only immediate children. Fall back to polling if the host can't watch this
// directory, or if a link's target can appear without an event in its parent.
function watchInput(file: string, identity: string | undefined, notify: () => void) {
  let watcher: ReturnType<typeof watch> | undefined;
  let timer: NodeJS.Timeout;
  let stopped = false;
  let version: string | null | undefined;
  const sample = () => {
    if (!watcher) {
      version = undefined;
      return;
    }
    clearTimeout(timer);
    timer = setTimeout(notify, 250).unref();
  };
  // watchFile takes its baseline asynchronously and shares the first caller's
  // interval. Compare even our first sample against discovery, then only rescan
  // a directory when its stamp changes or a fresh listing needs checking.
  const check = () => stat(file, { bigint: true, throwIfNoEntry: false }, (error, info) => {
    if (stopped) return;
    timer = setTimeout(check, 250).unref();
    const next = !error && info ? `${info.dev}:${info.ino}:${info.size}:${info.mtimeNs}:${info.ctimeNs}` : null;
    if (version === next) return;
    version = next;
    notify();
  });
  const poll = () => {
    if (stopped) return;
    watcher?.close();
    watcher = undefined;
    clearTimeout(timer);
    timer = setTimeout(check, 250).unref();
  };
  if (identity) {
    try {
      watcher = watch(file, { persistent: false }, (event, name) => {
        // A rename can be the directory itself or a child with the same name.
        if (event === "rename" && (!name || name === basename(file)) && stamp(file)?.identity !== identity) poll();
        notify();
      }).on("error", poll);
      sample();
    } catch {
      poll();
    }
  } else poll();
  const stop = () => {
    stopped = true;
    clearTimeout(timer);
    watcher?.close();
  };
  return { sample, stop };
}

function sameBaseline(a: WorkspaceListing, b: WorkspaceListing) {
  if (a.children !== b.children || (a.manifest === null) !== (b.manifest === null) ||
      a.manifest?.version !== b.manifest?.version || a.members?.size !== b.members?.size) return false;
  for (const [path, stamp] of a.members ?? []) if (stamp.version !== b.members?.get(path)?.version) return false;
  return true;
}

export default function reylo(options?: PluginOptions) {
  const given = pluginOptions(options);
  // The build's root: Vite's, else the working directory. The bundle carries the migrations of its
  // project, or of the project the `project` option names.
  let root = process.cwd();
  let viteRoot = false;
  let build: object | undefined;
  let disabled = false;
  let polling = false;
  let filtered = false;
  const concurrentBuild = "reylo: one plugin instance cannot run concurrent builds; create one per build.";
  let owner: object | undefined;
  const closed = new WeakSet<object>();
  // Rollup keeps one context per graph. Rolldown creates a context per hook,
  // but its contexts share one data object for that graph.
  const graph = (context: object): object => {
    const { meta, data } = context as { meta?: { rolldownVersion?: string }; data?: object };
    return meta?.rolldownVersion && data ? data : context;
  };
  const start = (context: object) => {
    const current = graph(context);
    if (closed.has(current)) throw new Error("reylo: this build has already ended.");
    if (owner && owner !== current) throw new Error(concurrentBuild);
    if (!owner) { owner = current; build = {}; buildUsed = false; }
  };
  const transforms = new Map<string, string[]>();
  // Each directory a placeholder lists, by its canonical path, to the placeholders that list it: an
  // entry added to or removed from it changes them.
  const listers = new Map<string, Set<string>>();
  const selectors = new Map<string, { files: Set<string>; dirs: Set<string>; workspace: WorkspaceWatch | undefined }>();
  const loading = new Set<Set<string>>();
  // Each workspace snapshot has its own directory list. Resolve just those directories
  // once, not the other paths each query watches.
  const workspacePaths = new WeakMap<string[], {
    anchor: string | undefined; root: string; dirs: Set<string>; outside: Map<string, WorkspaceListing>;
    members: Map<string, FileStamp>; resolved: Map<string, string>;
  }>();
  let dev: {
    emit(event: "change", path: string): boolean;
    unwatch?(path: string): unknown;
    add?(path: string): unknown;
    getWatched?(): Record<string, string[]>;
    options?: { cwd?: string; awaitWriteFinish?: { stabilityThreshold: number } };
  } | undefined;
  let activeMembers: ReadonlyMap<string, FileStamp> = new Map();
  // Vite and the registration sample can report the same edit in either order.
  const reported = new Map<string, string | undefined>();
  function firstReport(path: string) {
    const version = stamp(path)?.version;
    if (reported.has(path) && reported.get(path) === version) return false;
    reported.set(path, version);
    return true;
  }
  // Use the host's actual subscriptions rather than interpreting ignore patterns again.
  function subscribed(dir: string, watched: Record<string, string[]> | undefined) {
    const key = dev?.options?.cwd ? relative(dev.options.cwd, dir) || "." : dir;
    return !watched || watched[key]?.includes("package.json");
  }
  // Rolldown only watches existing paths. On Linux Vite can miss all but one missing file in
  // a directory outside the root. Watch each exact path once, notifying Vite directly or
  // changing an existing file only the affected modules watch in a build.
  let signals: string | undefined;
  let buildSignal: string | undefined;
  let signalUnavailable = false;
  let buildUsed = false;
  let serial = 0;
  function makeSignal(prefix = ""): string | undefined {
    if (signalUnavailable) return undefined;
    let created: string | undefined;
    try {
      if (!signals) {
        created = mkdtempSync(join(tmpdir(), "reylo-watch-"));
        signals = realpathSync.native(created);
      }
      const file = join(signals, `${prefix}${++serial}`);
      writeFileSync(file, "");
      return file;
    } catch {
      if (created && !signals) try { rmSync(created, { recursive: true, force: true }); } catch {}
      signalUnavailable = true;
      return undefined;
    }
  }
  // A new subscription starts after the build. Keep sending changes to existing
  // subscriptions meanwhile, even if another plugin fails before writeBundle.
  let building = false;
  let skipWrite = false;
  const unobserved = new Map<string, NodeJS.Timeout | undefined>();
  function observed(signal: string) {
    clearTimeout(unobserved.get(signal));
    unobserved.delete(signal);
  }
  function invalidate(signal: string, delay = 500) {
    observed(signal);
    try { writeFileSync(signal, String(++serial)); } catch {
      const fallback = signal !== buildSignal ? buildSignal : undefined;
      if (buildSignal === signal) buildSignal = undefined;
      for (const watch of pending.values()) if (watch.signal === signal) watch.signal = undefined;
      retired.add(signal);
      signalUnavailable = true;
      if (fallback) invalidate(fallback);
      return;
    }
    // Back off past the host's build delay. Stop after a minute if a filter ignores
    // the signal, but a slow build must not spend the new subscription's retry budget.
    if (delay <= 32_000) unobserved.set(signal, setTimeout(() => invalidate(signal, delay * 2), delay).unref());
    else if (building) unobserved.set(signal, undefined);
  }
  function finish() {
    building = false;
    for (const [signal, timer] of unobserved) {
      clearTimeout(timer);
      unobserved.set(signal, setTimeout(() => invalidate(signal), 250).unref());
    }
  }
  // The host can still watch the previous graph through writeBundle. Removing its
  // signals then starts another build. Stop polling now, but unlink at the next start.
  const retired = new Set<string>();
  const pending = new Map<string, {
    signal: string | undefined; ids: Set<string>; notify: () => void; stop: () => void; rebind: (identity: string | undefined) => void;
    refresh: () => void;
    workspace: WorkspaceWatch | undefined;
    directory: WorkspaceListing | undefined; listing: string | undefined; bound: string | undefined; native: boolean;
  }>();
  // A native subscription follows its inode, not the path. Repair subscriptions
  // independently of whether Vite wants a reload for the replaced manifest.
  function rebindTree(dir: string) {
    const root = pending.get(dir);
    if (!root?.directory?.identity || root.bound === stamp(dir)?.identity) return;
    const prefix = dir + sep;
    for (const [path, watch] of pending) {
      if (watch.directory && (path === dir || path.startsWith(prefix))) {
        watch.bound = stamp(path)?.identity;
        if (watch.native) watch.rebind(watch.bound);
      }
    }
  }
  // A swap can change several listings before the manifest watch fires. Batch
  // all those notifications until the external manifests have stopped changing.
  const waiting = new Map<string, string>();
  let settling: NodeJS.Timeout | undefined;
  function notifyQueries(files: Iterable<[string, string]>) {
    const queries = new Set<string>();
    for (const [source, file] of files) {
      const watch = pending.get(file);
      if (!watch) continue;
      if (source !== file && !firstReport(source)) continue;
      const signal = watch.signal ?? (!dev ? buildSignal : undefined);
      if (signal) invalidate(signal);
      else {
        for (const changes of loading) changes.add(file);
        for (const id of watch.ids) queries.add(id);
      }
    }
    for (const id of queries) dev?.emit("change", id);
  }
  function afterWrites(file: string, source = file) {
    const delay = dev?.options?.awaitWriteFinish?.stabilityThreshold;
    if (!delay) return notifyQueries([[source, file]]);
    waiting.set(source, file);
    // Listing churn is not a write. Only a manifest version change starts
    // another interval, even when the replacement kept the same inode.
    if (settling) return;
    // Take a baseline even if a query without drivers starts the window. If the
    // workspace loads later, its first queued change needs a full interval too.
    let workspace = pending.get(file)?.workspace ?? selectors.values().find((s) => s.workspace)?.workspace;
    const snapshot = () => {
      workspace ??= waiting.values().map((path) => pending.get(path)?.workspace).find(Boolean);
      if (!workspace) return;
      const watched = dev?.getWatched?.();
      // A directory can acquire a new package mid-window. Sample discovery's
      // current members, not just the files Vite already knows about.
      const versions: [string, string][] = [];
      for (const listing of workspace.listings().values()) {
        for (const [dir, value] of listing.members ?? []) {
          if (!activeMembers.has(join(dir, "package.json")) || subscribed(dir, watched)) versions.push([dir, value.version]);
        }
      }
      return JSON.stringify(versions.sort());
    };
    let before = snapshot();
    const check = () => {
      const after = snapshot();
      if (before !== after) {
        before = after;
        settling = setTimeout(check, delay).unref();
        return;
      }
      settling = undefined;
      const ready = [...waiting];
      waiting.clear();
      notifyQueries(ready);
    };
    settling = setTimeout(check, delay).unref();
  }
  const inputs = new Map<string, Set<string>>();
  function watchChanges(id: string, missing: string[], listings?: ReadonlyMap<string, WorkspaceListing>, workspace?: WorkspaceWatch) {
    const next = new Set(listings?.keys());
    for (const file of missing) {
      // In a recursive workspace nearly every directory lacks a package.json.
      // Use the listing's subscription for its creation, not a second watcher.
      if (basename(file) !== "package.json" || listings?.get(dirname(file))?.manifest !== null) next.add(file);
    }
    for (const path of inputs.get(id) ?? []) {
      if (next.has(path)) continue;
      const watch = pending.get(path)!;
      watch.ids.delete(id);
      if (!watch.ids.size) {
        watch.stop();
        waiting.delete(path);
        pending.delete(path);
        if (watch.signal) {
          observed(watch.signal);
          retired.add(watch.signal);
        }
      }
    }
    if (next.size) inputs.set(id, next);
    else inputs.delete(id);
    const files: string[] = [];
    for (const file of next) {
      let watch = pending.get(file);
      const directory = listings?.get(file);
      const listing = directory?.children;
      // A native watch follows its inode when an ancestor moves. Check the path at
      // each literal prefix; a new identity rebinds the whole subtree on reload.
      const native = !polling && !!directory?.identity && !!listings?.get(dirname(file))?.identity;
      // A subscription belongs to a path and inode, not a discovery snapshot.
      if (!watch || watch.native !== native || watch.bound !== directory?.identity || !!watch.directory !== !!directory) {
        if (watch?.directory && directory) watch.notify();
        watch?.stop();
        let signal = watch?.signal;
        if (!dev && !signal) {
          signal = makeSignal();
        }
        const ids = watch?.ids ?? new Set<string>();
        let link: ReturnType<typeof watchInput> | undefined;
        let present = false;
        const versions = new Map<string, string | undefined>();
        const notify = () => {
          const current = pending.get(file);
          if (current?.notify !== notify) return;
          const directory = current.directory;
          const child = directory?.manifest === null ? join(file, "package.json") : undefined;
          const after = directory ? children(file, directory, pending.get(dirname(file))?.directory) : existsSync(file) ? "present" : undefined;
          const found = child !== undefined && existsSync(child);
          if (child && !found && !link) {
            try {
              if (lstatSync(child, { throwIfNoEntry: false })?.isSymbolicLink()) link = watchInput(child, undefined, notify);
            } catch {}
          }
          // The first sample also covers edits between emission and Vite
          // attaching its asynchronous watch to the replacement manifest.
          let watched: Record<string, string[]> | undefined;
          for (const [dir, before] of directory?.members ?? []) {
            const member = join(file, basename(dir));
            rebindTree(member);
            const next = stamp(join(dir, "package.json"))?.version;
            const previous = versions.has(dir) ? versions.get(dir) : before.version;
            if (next === previous) continue;
            versions.set(dir, next);
            watched ??= dev?.getWatched?.();
            const path = join(member, "package.json");
            if (subscribed(dir, watched) && (!reported.has(path) || reported.get(path) !== next)) afterWrites(file, path);
          }
          if (current.listing === after && present === found) return;
          if (directory) current.workspace?.invalidate();
          present = found;
          current.listing = after;
          afterWrites(file);
        };
        let subscription = watchInput(file, native ? directory?.identity : undefined, notify);
        const rebind = (identity: string | undefined) => {
          subscription.stop();
          subscription = watchInput(file, identity, notify);
        };
        const refresh = () => {
          link?.stop();
          link = undefined;
          present = false;
          versions.clear();
          subscription.sample();
        };
        const stop = () => { subscription.stop(); link?.stop(); };
        pending.set(file, (watch = { signal, ids, notify, stop, rebind, refresh, directory, listing, bound: directory?.identity, native, workspace }));
      } else if (watch.directory !== directory || watch.listing !== listing) {
        // Reconcile the previous baseline before replacing it: another SQL load
        // can finish before the event that would refresh the earlier queries.
        if (watch.listing !== listing || (directory && watch.directory && !sameBaseline(watch.directory, directory))) {
          if (directory) watch.notify();
          watch.listing = listing;
          watch.refresh();
        }
        watch.directory = directory;
      }
      watch.workspace = workspace;
      watch.ids.add(id);
      if (!dev && !watch.signal) watch.signal = makeSignal();
      if (watch.signal) files.push(watch.signal);
      else if (!dev && buildSignal) files.push(buildSignal);
      else if (!dev && (basename(file) === "package.json" || basename(file) === ".reylo.yaml" || basename(file) === ".reylo.yml" || basename(file) === ".env" || basename(file) === ".env.local" || basename(file) === "go.mod" || basename(file) === "Cargo.toml")) files.push(file);
    }
    return files;
  }
  function closeWatches() {
    retired.clear();
    for (const timer of unobserved.values()) clearTimeout(timer);
    unobserved.clear();
    clearTimeout(settling);
    settling = undefined;
    waiting.clear();
    for (const { stop } of pending.values()) stop();
    pending.clear();
    inputs.clear();
    selectors.clear();
    activeMembers = new Map();
    reported.clear();
    if (signals) try { rmSync(signals, { recursive: true, force: true }); } catch {}
    signals = undefined;
    buildSignal = undefined;
  }
  return {
    name: "reylo",
    enforce: "pre" as const,
    options(options: { cwd?: unknown; watch?: false | { include?: unknown; exclude?: unknown; skipWrite?: boolean | undefined } | undefined }) {
      if (build) throw new Error(concurrentBuild);
      // Rolldown's own working directory, which a workspace build (tsdown's) sets to the package it
      // builds while the process runs from the workspace's root, read again for each build of a
      // plugin reused across them. Vite's root, read before, wins.
      if (!viteRoot) root = typeof options.cwd === "string" ? resolve(options.cwd) : process.cwd();
      const watch = options.watch;
      filtered = !!watch && (watch.include != null || watch.exclude != null);
      skipWrite = !!watch && !!watch.skipWrite;
    },
    configResolved(config: { root: string; server?: { watch?: unknown } }) {
      root = config.root;
      viteRoot = true;
      const options = config.server?.watch;
      disabled = options === null;
      polling = usesPolling(options);
    },
    buildStart(this: object) {
      building = !dev;
      signalUnavailable = false;
      if (signals && !existsSync(signals)) {
        for (const signal of unobserved.keys()) observed(signal);
        for (const watch of pending.values()) watch.signal = undefined;
        retired.clear();
        signals = undefined;
        buildSignal = undefined;
      }
      if (buildSignal) observed(buildSignal);
      for (const file of retired) try { rmSync(file, { force: true }); } catch {}
      retired.clear();
      // A dev server starts once for many rebuilds. Only a bounded build can share driver discovery.
      if (!dev) {
        const meta = (this as { meta?: { rolldownVersion?: string; watchMode?: boolean } }).meta;
        if (meta?.rolldownVersion && meta.watchMode && owner === graph(this)) {
          owner = undefined; build = undefined; buildUsed = false;
        }
        start(this);
      }
    },
    // Vite's dev server bundles a dependency before any plugin's `load` runs, which would leave the
    // placeholder empty: reylo stays out of that, in every environment (the Cloudflare plugin's
    // Worker is one of its own), and is served as its modules are.
    //
    // Vitest loads a package from node_modules with Node's own loader, which no plugin sees, so the
    // placeholder of an installed reylo would stay empty there and `migrate` would read the
    // migrations of whatever directory the tests run in. Vitest runs reylo through the plugins
    // instead, so that tests and their global setup run the migrations a build of the same config
    // embeds. A config that inlines every dependency already does.
    // Vite's own config type has no `test`, which Vitest adds, so the hook takes any config.
    config(config: object = {}) {
      const inline = (config as { test?: { server?: { deps?: { inline?: unknown } } } }).test?.server?.deps?.inline === true ? {} : { test: { server: { deps: { inline: ["reylo"] } } } };
      return { optimizeDeps: { exclude: ["reylo"] }, ...inline };
    },
    configEnvironment() {
      return { optimizeDeps: { exclude: ["reylo"] } };
    },
    resolveId: {
      order: "pre" as const,
      filter: { id: /\.sql$/ },
      handler(source: string, importer: string | undefined): string | null {
        if (!source.endsWith(".sql") || importer === undefined) return null;
        if (!source.startsWith("./") && !source.startsWith("../")) return null;
        // An importer may carry a query (`?v=…`) or be a virtual module, whose path is no directory.
        const from = importer.replace(/[?#].*$/, "");
        if (!isAbsolute(from)) return null;
        const path = resolve(dirname(from), source);
        return existsSync(path) ? path : null;
      },
    },
    load: {
      filter: { id: /\.sql$|embedded-migrations\.[jt]s(?:\?.*)?$/ },
      async handler(this: { addWatchFile(id: string): void; warn(message: string): void; meta?: { watchMode: boolean; rolldownVersion?: string } }, id: string) {
        if (!makes(id)) return null;
        // reylo's placeholder takes the project's migrations, for `migrate`.
        if (!id.endsWith(".sql")) {
          const { dir, named } = migrationsRoot(given, root);
          const { code, watched, dirs: listed, warning, error } = await (await tooling(root)).embeddedModule(dir, named);
          if (warning) this.warn(warning);
          for (const file of [...watched, ...listed]) this.addWatchFile(file);
          for (const dir of listed) {
            const key = canonical(dir);
            listers.set(key, (listers.get(key) ?? new Set()).add(id.replace(/\?.*$/, "")));
          }
          if (error !== undefined) throw new Error(`reylo: ${error}`);
          return { code, map: null };
        }
        if (!dev && this.meta) start(this);
        const compilation = dev ? undefined : build;
        const { bundledModule } = await tooling(dirname(id));
        if (!dev && (compilation !== build || closed.has(graph(this)))) throw new Error("reylo: this build has already ended.");
        buildUsed = true;
        if (build && !dev && this.meta?.watchMode) {
          buildSignal ??= makeSignal("build-");
          if (buildSignal) this.addWatchFile(buildSignal);
        }
        let result: Awaited<ReturnType<typeof bundledModule>>;
        for (;;) {
          const changes = new Set<string>();
          if (dev && !disabled) loading.add(changes);
          try {
            if (!dev && (compilation !== build || closed.has(graph(this)))) throw new Error("reylo: this build has already ended.");
            result = await bundledModule(id, readSqlFile(id), root, compilation);
            if (!dev && (compilation !== build || closed.has(graph(this)))) throw new Error("reylo: this build has already ended.");
          } finally {
            loading.delete(changes);
          }
          if (!dev || disabled) break;
          const { watched, missing, directories, manifestDirs = [] } = result;
          // Use one source of events per path, even if another plugin watches the parent too.
          const base = canonical(root);
          const prefix = base + sep;
          let paths = workspacePaths.get(directories);
          // The walk never follows symlinks below the workspace. Check one listed directory
          // in case the workspace itself moved behind a symlink without its stamps changing.
          const first = directories[0] ?? manifestDirs[0];
          const anchor = first && canonical(first);
          if (!paths || paths.anchor !== anchor || paths.root !== base) {
            const resolved = new Map(directories.map((dir) => [dir, canonical(dir)]));
            // Vite treats addWatchFile paths as imports in a client transform. It already
            // watches the root; check only the immediate children of outside directories.
            const dirs = new Set<string>();
            const outside = new Map<string, WorkspaceListing>();
            const members = new Map<string, FileStamp>();
            for (const [path, listing] of result.listings ?? []) {
              const dir = resolved.get(path) ?? canonical(path);
              if (dir === base || dir.startsWith(prefix)) {
                if (listing.identity) dirs.add(dir);
              } else {
                outside.set(dir, listing);
                for (const [member, before] of listing.members ?? []) {
                  // Rebind the spelling passed to addWatchFile, even behind a symlink.
                  if (!join(dir, basename(member), "package.json").startsWith(prefix)) members.set(join(member, "package.json"), before);
                }
              }
            }
            for (const dir of manifestDirs) resolved.set(dir, canonical(dir));
            paths = { anchor, root: base, dirs, outside, members, resolved };
            workspacePaths.set(directories, paths);
          }
          // Several selectors sit beside each other. Resolve each parent once per load,
          // but not across loads, since a symlink outside the workspace can move.
          const local = new Map<string, string>();
          const resolved = paths.resolved;
          const file = (path: string) => selector(path, resolved, local);
          const files = new Set(watched.map(file));
          const outside: string[] = [];
          for (const path of missing.map(file)) {
            if (path.startsWith(prefix)) files.add(path);
            else outside.push(path);
          }
          // Vite may already have delivered a matching event while emission was in flight.
          // Recompute before returning the module, since Vite has nothing to invalidate yet.
          if ([...changes].some((path) => files.has(path) || paths.dirs.has(path) || paths.outside.has(path) || outside.includes(path))) {
            result.workspace?.invalidate();
            continue;
          }
          // Vite can still be watching the old inode after a directory swap. Rebind
          // only replaced external manifests, keeping Vite's ignore and write rules.
          let stale = false;
          for (const [file, { identity, version }] of paths.members) {
            const previous = activeMembers.get(file)?.identity;
            if (previous === identity) continue;
            if (previous && dev.unwatch && dev.add) {
              dev.unwatch(file);
              dev.add(file);
            }
            // An edit during emission could not reach the old watcher.
            if (stamp(file)?.version !== version) {
              stale = true;
              for (const pending of loading) pending.add(selector(file, resolved, local));
            }
          }
          // A dialect without driver discovery has no snapshot to replace another query's.
          if (result.workspace) activeMembers = paths.members;
          if (stale) continue;
          selectors.set(id, { files, dirs: paths.dirs, workspace: result.workspace });
          watchChanges(id, outside, paths.outside, result.workspace);
          break;
        }
        const { watched, missing } = result;
        // A new analysis of the statement (the type check's, after a migration) rebuilds the module,
        // and so does a change to the project file or a `.env` file, which the module's text reads.
        for (const file of watched) this.addWatchFile(file);
        if (!dev && this.meta?.watchMode) {
          // An error stops Rollup before transform. Its shared watcher misses siblings on
          // Linux, so use signals too unless a filter requires the original paths.
          const signals = this.meta.rolldownVersion || ("error" in result && !filtered);
          if (!signals) {
            for (const file of missing) this.addWatchFile(file);
            transforms.set(id, missing.sort());
          }
          for (const file of watchChanges(id, signals ? missing : [], result.listings, result.workspace)) this.addWatchFile(file);
          if (signalUnavailable) {
            this.addWatchFile(id);
            this.warn("reylo: cannot create watch signals; missing selectors and rejected builds may need another watched edit to rebuild.");
          }
        } else if (!dev) for (const file of missing) this.addWatchFile(file);
        if ("error" in result) throw result.error;
        this.addWatchFile(result.entry);
        return { code: result.code, map: null };
      },
    },
    // Rollup gives each transform dependency its own watcher. A single shared watcher can miss
    // sibling creations on Linux. Keep the real paths so watch.include and watch.exclude apply.
    // Identical JS can have different dependencies. Check before another plugin accepts the
    // cached transform, but leave it alone when it still watches the same paths.
    shouldTransformCachedModule: {
      order: "pre" as const,
      handler({ id, meta }: { id: string; meta: Record<string, unknown> }) {
        const files = transforms.get(id);
        if (!files) return null;
        const cached = meta.reylo;
        if (!Array.isArray(cached) || cached.length !== files.length || files.some((file, i) => file !== cached[i])) return true;
        return null;
      },
    },
    transform: {
      filter: { id: /\.sql$/ },
      handler(this: { addWatchFile(id: string): void }, _code: string, id: string) {
        const files = transforms.get(id);
        if (!files) return null;
        for (const file of files) this.addWatchFile(file);
        return { meta: { reylo: files } };
      },
    },
    // Vitest keeps a transformed module across runs (`fsModuleCache`, on by default from Vitest
    // 5.0.5), keyed by its file's text, and in watch mode keeps its key until that file changes.
    // Every module `load` makes changes with more than its file: a `.sql` module with the analysis
    // (a migration), the project file and `.env`, and the placeholder with the project's migrations.
    // A key generator is synchronous where a module may wait on the database, so Vitest keeps none:
    // `load` makes each one again, from `reylo/.cache/` while the schema is unchanged.
    configureVitest(context: VitestContext) {
      const key = ({ id }: { id: string }) => (makes(id) ? false : undefined);
      // Vitest 4 has only the experimental name, which Vitest 5 keeps as a deprecated one.
      if (context.defineCacheKeyGenerator) context.defineCacheKeyGenerator(key);
      else context.experimental_defineCacheKeyGenerator?.(key);
    },
    // The dev server's watcher, which Vitest's watch mode reads too, reports an entry added to or
    // removed from a directory as that entry, which no module was built from: an entry, a file or a
    // directory, of a directory a placeholder lists is reported as a change to the placeholder's own
    // file, which rebuilds it and reruns what imports it, as an edit to a migration does. The
    // placeholder is a module on every platform, where a directory is not: Vite keeps a directory
    // it watches under the path as given, which on Windows is not the path Vitest looks it up by.
    // The watcher is chokidar's, an EventEmitter, though Vite 8's type of it declares no `emit`, so
    // the type here leaves it optional for Vite's to fit, and the hook reads it as it is.
    configureServer(server: { watcher: { on(event: "add" | "unlink" | "addDir" | "unlinkDir" | "change", listener: (path: string) => void): unknown; emit?(event: "change", path: string): boolean } }) {
      const watcher = server.watcher as typeof server.watcher & NonNullable<typeof dev>;
      const emit = (path: string) => watcher.emit("change", path);
      dev = watcher;
      if ("options" in server.watcher) polling ||= usesPolling(server.watcher.options);
      let notifying = false;
      const changed = (path: string, directory = false) => {
        if (notifying || (!selectors.size && !loading.size)) return;
        const key = selector(path);
        const manifest = basename(key) === "package.json";
        if (manifest && pending.get(dirname(dirname(key)))?.directory?.members && !firstReport(key)) return;
        for (const changes of loading) {
          changes.add(key);
          if (directory) changes.add(dirname(key));
        }
        notifying = true;
        try {
          for (const [id, { files, dirs, workspace }] of selectors) {
            if (!files.has(key) && !(directory && dirs.has(dirname(key)))) continue;
            if (directory || manifest) workspace?.invalidate();
            emit(id);
          }
        } finally {
          notifying = false;
        }
      };
      const listed = (path: string, directory: boolean) => {
        changed(path, directory);
        const placeholders = listers.size ? listers.get(canonical(dirname(path))) : undefined;
        for (const placeholder of placeholders ?? []) emit(placeholder);
      };
      for (const event of ["add", "unlink", "addDir", "unlinkDir"] as const) server.watcher.on(event, (path) => {
        if (event === "unlink" && path.endsWith(".sql")) {
          const removed = canonical(path);
          for (const id of selectors.keys()) if (canonical(id) === removed) {
            selectors.delete(id);
            watchChanges(id, []);
          }
        }
        listed(path, event.endsWith("Dir"));
      });
      server.watcher.on("change", (path) => changed(path));
    },
    watchChange(id: string) {
      if (unobserved.size) observed(resolve(id));
    },
    closeWatcher(this: object) {
      const meta = (this as { meta?: { rolldownVersion?: string } }).meta;
      if (!meta?.rolldownVersion) closed.add(graph(this));
      else if (owner === graph(this)) { owner = undefined; build = undefined; buildUsed = false; }
      closeWatches();
    },
    closeBundle(this: object, error?: Error) {
      if (error && !(this as { meta?: { rolldownVersion?: string } }).meta?.rolldownVersion) closed.add(graph(this));
      const meta = (this as { meta?: { rolldownVersion?: string; watchMode?: boolean } }).meta;
      if (!(meta?.rolldownVersion && meta.watchMode) && owner === graph(this)) {
        owner = undefined; build = undefined; buildUsed = false;
      }
      if (dev) closeWatches();
    },
    writeBundle: { order: "post" as const, sequential: true, handler: finish },
    renderError: { order: "post" as const, sequential: true, handler: finish },
    buildEnd: {
      order: "post" as const,
      sequential: true,
      async handler(this: { getModuleIds(): Iterable<string>; getWatchFiles?(): string[] }, error?: Error) {
        if (!dev && owner !== graph(this)) {
          if ((!owner && !buildUsed) || error?.message.includes(concurrentBuild)) return;
          throw new Error("reylo: cannot identify this build's plugin context; create one plugin per build.");
        }
        const current = buildUsed ? build : undefined;
        if (!dev && owner && !(this as { meta?: { rolldownVersion?: string } }).meta?.rolldownVersion) closed.add(owner);
        build = undefined;
        owner = undefined;
        buildUsed = false;
        transforms.clear();
        // A query no longer imported will never reach load again. A failed graph is incomplete:
        // its inputs must survive so the next fix can rebuild it.
        if (!dev && !error && inputs.size) {
          const live = new Set(this.getModuleIds());
          for (const id of inputs.keys()) if (!live.has(id)) watchChanges(id, []);
        }
        await releaseConnections();
        const valid = !current || (await tooling(root)).finishBuild(current);
        if (error || skipWrite || !valid) finish();
        if (!valid) {
          if (buildSignal) invalidate(buildSignal);
          if (!error) throw Object.assign(new Error("reylo: project or package inputs changed during the build; try again."), { watchFiles: this.getWatchFiles?.() ?? [] });
        }
      },
    },
  };
}
