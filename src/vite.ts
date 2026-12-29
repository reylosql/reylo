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
//
// `load` says its module is JavaScript (`moduleType: "js"`): Rolldown, and so Vite 8, otherwise takes a
// module's type from its file's extension, and a host that maps `.sql` to text (`moduleTypes`, tsdown's
// `loader`, Alchemy's default for every bundle) exported the generated code as a string. Vite and Rollup
// ignore the field.
import { existsSync, mkdtempSync, realpathSync, rmSync, stat, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, isAbsolute, join, resolve, sep } from "node:path";
import { readSqlFile } from "./sql-text.ts";
import { isPlaceholder } from "./placeholder.ts";
import { releaseConnections, tooling } from "./tooling-loader.ts";
import { canonical } from "./file-stamp.ts";
import { migrationsRoot, pluginOptions, type PluginOptions } from "./plugin-options.ts";

/** What Vitest hands a plugin's `configureVitest`, as far as it is used here. */
type VitestContext = {
  defineCacheKeyGenerator?(generate: (module: { id: string }) => false | undefined): void;
  experimental_defineCacheKeyGenerator?(generate: (module: { id: string }) => false | undefined): void;
};

/** What `load` answers with. Every module it makes states its type, or the host picks one from the file's extension. */
type Loaded = { code: string; map: null; moduleType: "js" };

/** Whether `id` is a module the plugin makes: a `.sql` file's, or reylo's placeholder, filled with the project's migrations. A Vite id may carry a query (`?v=…`), which no file's path holds. */
function makes(id: string): boolean {
  return id.endsWith(".sql") || isPlaceholder(id.replace(/\?.*$/, ""));
}

// A selector may itself be a symlink. Its name must be the same before and after it exists.
// Several sit beside each other, so one load passes `parents`, but not two: a link can move.
function selector(path: string, parents?: Map<string, string>): string {
  const dir = dirname(path);
  let parent = parents?.get(dir);
  if (parent === undefined) {
    parent = canonical(dir);
    parents?.set(dir, parent);
  }
  return join(parent, basename(path));
}

/** Say whether `file` is there, every 250 ms. `watchFile` takes its baseline asynchronously and
 * shares its first caller's interval, so a file made before its first sample would go unseen. */
function pollPresence(file: string, sampled: (present: boolean) => void): () => void {
  let timer: NodeJS.Timeout;
  let stopped = false;
  const next = () => {
    timer = setTimeout(() => stat(file, (error) => {
      if (stopped) return;
      next();
      sampled(!error);
    }), 250).unref();
  };
  next();
  return () => {
    stopped = true;
    clearTimeout(timer);
  };
}

export default function reylo(options?: PluginOptions) {
  const given = pluginOptions(options);
  // The build's root: Vite's, else the working directory. The bundle carries the migrations of its
  // project, or of the project the `project` option names.
  let root = process.cwd();
  let viteRoot = false;
  let build: object | undefined;
  let disabled = false;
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
  // Each query's project files that Vite's own watcher reports, by the paths it reports them under.
  const selectors = new Map<string, Set<string>>();
  const loading = new Set<Set<string>>();
  let dev: { emit(event: "change", path: string): boolean; options?: { awaitWriteFinish?: { stabilityThreshold: number } } } | undefined;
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
  const pending = new Map<string, { signal: string | undefined; ids: Set<string>; present: boolean; stop: () => void }>();
  function notifyQueries(files: Iterable<string>) {
    const queries = new Set<string>();
    for (const file of files) {
      const watch = pending.get(file);
      if (!watch) continue;
      const signal = watch.signal ?? (!dev ? buildSignal : undefined);
      if (signal) invalidate(signal);
      else {
        for (const changes of loading) changes.add(file);
        for (const id of watch.ids) queries.add(id);
      }
    }
    for (const id of queries) dev?.emit("change", id);
  }
  // Vite holds back its own events until a file's writes have settled (`awaitWriteFinish`). Give a
  // new file as long, and report the ones that appear meanwhile together.
  const waiting = new Set<string>();
  let settling: NodeJS.Timeout | undefined;
  function afterWrites(file: string) {
    const delay = dev?.options?.awaitWriteFinish?.stabilityThreshold;
    if (!delay) return notifyQueries([file]);
    waiting.add(file);
    settling ??= setTimeout(() => {
      settling = undefined;
      const ready = [...waiting];
      waiting.clear();
      notifyQueries(ready);
    }, delay).unref();
  }
  const inputs = new Map<string, Set<string>>();
  /** Watch for the files `id` found missing to appear, and return those the host is to watch for them in a build. */
  function watchMissing(id: string, missing: string[]) {
    const next = new Set(missing);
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
      if (!watch) {
        const added = { signal: undefined, ids: new Set<string>(), present: false, stop: pollPresence(file, (present) => {
          if (present === added.present) return;
          added.present = present;
          afterWrites(file);
        }) };
        pending.set(file, (watch = added));
      }
      // This load found it missing, whatever an earlier sample said.
      watch.present = false;
      watch.ids.add(id);
      if (dev) continue;
      watch.signal ??= makeSignal();
      files.push(watch.signal ?? buildSignal ?? file);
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
      disabled = config.server?.watch === null;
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
      // A dev server starts once for many rebuilds. Only a bounded build holds its modules to one version of their inputs.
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
      async handler(this: { addWatchFile(id: string): void; warn(message: string): void; meta?: { watchMode: boolean; rolldownVersion?: string } }, id: string): Promise<Loaded | null> {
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
          return { code, map: null, moduleType: "js" };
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
            result = await bundledModule(id, readSqlFile(id), compilation);
            if (!dev && (compilation !== build || closed.has(graph(this)))) throw new Error("reylo: this build has already ended.");
          } finally {
            loading.delete(changes);
          }
          if (!dev || disabled) break;
          // Vite treats addWatchFile paths as imports in a client transform, so leave it the files
          // that are there and, under the root it watches, the ones that may appear.
          const prefix = canonical(root) + sep;
          const parents = new Map<string, string>();
          const files = new Set(result.watched.map((path) => selector(path, parents)));
          const outside: string[] = [];
          for (const path of result.missing.map((path) => selector(path, parents))) {
            if (path.startsWith(prefix)) files.add(path);
            else outside.push(path);
          }
          // Vite may already have delivered a matching event while emission was in flight.
          // Recompute before returning the module, since Vite has nothing to invalidate yet.
          if ([...changes].some((path) => files.has(path) || outside.includes(path))) continue;
          selectors.set(id, files);
          watchMissing(id, outside);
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
          for (const file of watchMissing(id, signals ? missing : [])) this.addWatchFile(file);
          if (signalUnavailable) {
            this.addWatchFile(id);
            this.warn("reylo: cannot create watch signals; missing selectors and rejected builds may need another watched edit to rebuild.");
          }
        } else if (!dev) for (const file of missing) this.addWatchFile(file);
        if ("error" in result) throw result.error;
        this.addWatchFile(result.entry);
        return { code: result.code, map: null, moduleType: "js" };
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
      let notifying = false;
      const changed = (path: string) => {
        if (notifying || (!selectors.size && !loading.size)) return;
        const key = selector(path);
        for (const changes of loading) changes.add(key);
        notifying = true;
        try {
          for (const [id, files] of selectors) if (files.has(key)) emit(id);
        } finally {
          notifying = false;
        }
      };
      for (const event of ["add", "unlink", "addDir", "unlinkDir"] as const) server.watcher.on(event, (path) => {
        if (event === "unlink" && path.endsWith(".sql")) {
          const removed = canonical(path);
          for (const id of selectors.keys()) if (canonical(id) === removed) {
            selectors.delete(id);
            watchMissing(id, []);
          }
        }
        changed(path);
        const placeholders = listers.size ? listers.get(canonical(dirname(path))) : undefined;
        for (const placeholder of placeholders ?? []) emit(placeholder);
      });
      server.watcher.on("change", changed);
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
          for (const id of inputs.keys()) if (!live.has(id)) watchMissing(id, []);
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
