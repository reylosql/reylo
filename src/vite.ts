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
import { existsSync, mkdtempSync, readdirSync, realpathSync, rmSync, stat, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, isAbsolute, join, resolve, sep } from "node:path";
import { readSqlFile } from "./sql-text.ts";
import { isPlaceholder } from "./placeholder.ts";
import { releaseConnections, tooling } from "./tooling-loader.ts";

/** What Vitest hands a plugin's `configureVitest`, as far as it is used here. */
type VitestContext = {
  defineCacheKeyGenerator?(generate: (module: { id: string }) => false | undefined): void;
  experimental_defineCacheKeyGenerator?(generate: (module: { id: string }) => false | undefined): void;
};

/** Whether `id` is a module the plugin makes: a `.sql` file's, or reylo's placeholder, filled with the project's migrations. A Vite id may carry a query (`?v=…`), which no file's path holds. */
function makes(id: string): boolean {
  return id.endsWith(".sql") || isPlaceholder(id.replace(/\?.*$/, ""));
}

/** A directory's path as the file system names it, since a watcher may name it another way than the project's root does (on Windows, by its short 8.3 name or with another drive letter's case). A directory not made yet is named through its nearest existing ancestor, so that its name holds once it is made. */
function canonical(path: string): string {
  const rest: string[] = [];
  for (let at = resolve(path); ; at = dirname(at)) {
    try {
      return join(realpathSync.native(at), ...rest);
    } catch {
      if (dirname(at) === at) return resolve(path);
      rest.unshift(basename(at));
    }
  }
}

// A selector may itself be a symlink. Its name must be the same before and after it exists.
function selector(path: string): string {
  return join(canonical(dirname(path)), basename(path));
}

/** Only subdirectories can be new packages. A build writing a file here changes the directory's
 * timestamp too, and rebuilding on that would start the same build over again. */
function children(dir: string): string | undefined {
  try {
    return JSON.stringify(readdirSync(dir, { withFileTypes: true }).filter((e) => e.isDirectory()).map((e) => e.name).sort());
  } catch {
    return undefined;
  }
}

// watchFile takes its first stat asynchronously. A file created before then becomes its
// baseline. Compare even the first sample with the known absence or original directory listing.
function watchInput(file: string, directory: boolean, changed: () => void) {
  let before = directory ? children(file) : undefined;
  let stamp: string | null | undefined;
  let stopped = false;
  const poll = () => stat(file, { bigint: true, throwIfNoEntry: false }, (error, info) => {
    if (stopped) return;
    timer = setTimeout(poll, 250).unref();
    if (directory) {
      const next = !error && info ? `${info.ino}:${info.mtimeNs}:${info.ctimeNs}` : null;
      if (next === stamp) return;
      stamp = next;
    }
    const after = directory ? children(file) : !error && info ? "present" : undefined;
    if (before === after) return;
    before = after;
    changed();
  });
  let timer = setTimeout(poll, 250).unref();
  return () => {
    stopped = true;
    clearTimeout(timer);
  };
}

export default function reylo() {
  // The project whose migrations the bundle carries: Vite's root, else the working directory.
  let root = process.cwd();
  let build: object | undefined;
  let disabled = false;
  let filtered = false;
  const transforms = new Map<string, string[]>();
  // Each directory a placeholder lists, by its canonical path, to the placeholders that list it: an
  // entry added to or removed from it changes them.
  const listers = new Map<string, Set<string>>();
  const selectors = new Map<string, { files: Set<string>; dirs: Set<string> }>();
  let dev: { emit(event: "change", path: string): boolean } | undefined;
  // Rolldown only watches existing paths. On Linux Vite can miss all but one missing file in
  // a directory outside the root. Watch each exact path once, notifying Vite directly or
  // changing an existing file only the affected modules watch in a build.
  let signals: string | undefined;
  let serial = 0;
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
    writeFileSync(signal, String(++serial));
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
  const pending = new Map<string, { signal: string | undefined; ids: Set<string>; stop: () => void; directory: boolean }>();
  const inputs = new Map<string, Set<string>>();
  function watchChanges(id: string, missing: string[], directories: string[]) {
    const next = new Set([...missing, ...directories]);
    for (const path of inputs.get(id) ?? []) {
      if (next.has(path)) continue;
      const watch = pending.get(path)!;
      watch.ids.delete(id);
      if (!watch.ids.size) {
        watch.stop();
        pending.delete(path);
        if (watch.signal) {
          observed(watch.signal);
          retired.add(watch.signal);
        }
      }
    }
    if (next.size) inputs.set(id, next);
    else inputs.delete(id);
    const listed = new Set(directories);
    const files: string[] = [];
    for (const file of next) {
      let watch = pending.get(file);
      const directory = listed.has(file);
      if (!watch || watch.directory !== directory) {
        watch?.stop();
        let signal = watch?.signal;
        if (!dev && !signal) {
          signals ??= realpathSync.native(mkdtempSync(join(tmpdir(), "reylo-watch-")));
          signal = join(signals, String(++serial));
          writeFileSync(signal, "");
        }
        const ids = watch?.ids ?? new Set<string>();
        const stop = watchInput(file, directory, () => {
          if (signal) invalidate(signal);
          else for (const query of ids) dev?.emit("change", query);
        });
        pending.set(file, (watch = { signal, ids, stop, directory }));
      }
      watch.ids.add(id);
      if (watch.signal) files.push(watch.signal);
    }
    return files;
  }
  function closeWatches() {
    retired.clear();
    for (const timer of unobserved.values()) clearTimeout(timer);
    unobserved.clear();
    for (const watch of pending.values()) watch.stop();
    pending.clear();
    inputs.clear();
    selectors.clear();
    if (signals) rmSync(signals, { recursive: true, force: true });
    signals = undefined;
  }
  return {
    name: "reylo",
    enforce: "pre" as const,
    options(options: { watch?: false | { include?: unknown; exclude?: unknown; skipWrite?: boolean | undefined } | undefined }) {
      const watch = options.watch;
      filtered = !!watch && (watch.include != null || watch.exclude != null);
      skipWrite = !!watch && !!watch.skipWrite;
    },
    configResolved(config: { root: string; server?: { watch?: unknown } }) {
      root = config.root;
      disabled = config.server?.watch === null;
    },
    buildStart() {
      building = !dev;
      for (const file of retired) rmSync(file, { force: true });
      retired.clear();
      // A dev server starts once for many rebuilds. Only a bounded build can share driver discovery.
      if (!dev) build = {};
    },
    // Vite's dev server bundles a dependency before any plugin's `load` runs, which would leave the
    // placeholder empty: reylo stays out of that, in every environment (the Cloudflare plugin's
    // Worker is one of its own), and is served as its modules are.
    config() {
      return { optimizeDeps: { exclude: ["reylo"] } };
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
          const { code, watched, dirs: listed, warning } = await (await tooling(root)).embeddedModule(root);
          if (warning) this.warn(warning);
          for (const file of [...watched, ...listed]) this.addWatchFile(file);
          for (const dir of listed) {
            const key = canonical(dir);
            listers.set(key, (listers.get(key) ?? new Set()).add(id.replace(/\?.*$/, "")));
          }
          return { code, map: null };
        }
        const result = await (await tooling(dirname(id))).bundledModule(id, readSqlFile(id), root, dev ? undefined : build);
        const { watched, missing, directories } = result;
        // A new analysis of the statement (the type check's, after a migration) rebuilds the module,
        // and so does a change to the project file or a `.env` file, which the module's text reads.
        for (const file of watched) this.addWatchFile(file);
        if (dev && !disabled) {
          // Use one source of events per path, even if another plugin watches the parent too.
          const prefix = canonical(root) + sep;
          const files = new Set(watched.map(selector));
          const outside: string[] = [];
          for (const path of missing.map(selector)) {
            if (path.startsWith(prefix)) files.add(path);
            else outside.push(path);
          }
          selectors.set(id, { files, dirs: new Set(directories.map(canonical)) });
          watchChanges(id, outside, []);
          for (const dir of directories) this.addWatchFile(dir);
        } else if (!dev && this.meta?.watchMode) {
          // An error stops Rollup before transform. Its shared watcher misses siblings on
          // Linux, so use signals too unless a filter requires the original paths.
          const signals = this.meta.rolldownVersion || ("error" in result && !filtered);
          if (!signals) {
            for (const file of missing) this.addWatchFile(file);
            transforms.set(id, missing.sort());
          }
          for (const file of watchChanges(id, signals ? missing : [], directories)) this.addWatchFile(file);
        } else for (const file of missing) this.addWatchFile(file);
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
    configureServer(server: { watcher: { on(event: "add" | "unlink" | "addDir" | "unlinkDir" | "change", listener: (path: string) => void): unknown; emit(event: "change", path: string): boolean } }) {
      dev = server.watcher;
      let notifying = false;
      const changed = (path: string, directory = false) => {
        if (notifying || !selectors.size) return;
        const key = selector(path);
        notifying = true;
        try {
          for (const [id, { files, dirs }] of selectors) {
            if (files.has(key) || (directory && dirs.has(dirname(key)))) server.watcher.emit("change", id);
          }
        } finally {
          notifying = false;
        }
      };
      const listed = (path: string, directory: boolean) => {
        changed(path, directory);
        const placeholders = listers.size ? listers.get(canonical(dirname(path))) : undefined;
        for (const placeholder of placeholders ?? []) server.watcher.emit("change", placeholder);
      };
      for (const event of ["add", "unlink", "addDir", "unlinkDir"] as const) server.watcher.on(event, (path) => {
        if (event === "unlink" && path.endsWith(".sql")) {
          const removed = canonical(path);
          for (const id of selectors.keys()) if (canonical(id) === removed) {
            selectors.delete(id);
            watchChanges(id, [], []);
          }
        }
        listed(path, event.endsWith("Dir"));
      });
      server.watcher.on("change", (path) => changed(path));
    },
    watchChange(id: string) {
      if (unobserved.size) observed(resolve(id));
    },
    closeWatcher: closeWatches,
    closeBundle() {
      if (dev) closeWatches();
    },
    writeBundle: { order: "post" as const, sequential: true, handler: finish },
    renderError: { order: "post" as const, sequential: true, handler: finish },
    buildEnd: {
      order: "post" as const,
      sequential: true,
      async handler(this: { getModuleIds(): Iterable<string> }, error?: Error) {
        build = undefined;
        transforms.clear();
        // A query no longer imported will never reach load again. A failed graph is incomplete:
        // its inputs must survive so the next fix can rebuild it.
        if (!dev && !error && inputs.size) {
          const live = new Set(this.getModuleIds());
          for (const id of inputs.keys()) if (!live.has(id)) watchChanges(id, [], []);
        }
        await releaseConnections();
        if (error || skipWrite) finish();
      },
    },
  };
}
