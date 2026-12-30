// A webpack-style loader, for webpack 5, Rspack and Next.js with Turbopack, which take loaders
// (not plugins) for a file type. `reylo/turbopack` scopes its watches to the build root:
//   webpack / Rspack:  import { rule } from "reylo/webpack"; module.rules: [rule()]
//   Turbopack:         turbopack: { rules: { "*.sql": { loaders: ["reylo/turbopack"], as: "*.js" } } }
// Besides a `.sql` file, it fills reylo's placeholder module with the project's migrations, which
// `migrate` runs from the bundle (src/embedded-migrations.ts); `withReylo` gives Next.js both rules.
import { dirname } from "node:path";
import { isPlaceholder } from "./placeholder.ts";
import { readSqlFile } from "./sql-text.ts";
import { tooling } from "./tooling-loader.ts";
import { migrationsRoot, pluginOptions, type PluginOptions } from "./plugin-options.ts";

type LoaderContext = {
  resourcePath: string;
  /** The import's query with its `?`, empty where it has none; absent on Turbopack. */
  resourceQuery?: string;
  /** The directory the build takes as its root, webpack's `context` (Turbopack's project root), whose project's migrations the bundle carries. */
  rootContext?: string;
  _compilation?: Compilation;
  _compiler?: Compiler;
  /** The module the loader's result becomes, with the type the host's rules give it; absent on Turbopack. */
  _module?: { type?: string };
  addDependency(file: string): void;
  addMissingDependency?(file: string): void;
  /** A directory whose files, added or removed, rebuild the module; absent on a host that has none. */
  addContextDependency?(dir: string): void;
  /** A warning the build prints; absent on a host that has none. */
  emitWarning?(warning: Error): void;
  /** Absent on a host that keeps no result of a loader. */
  cacheable?(flag: boolean): void;
  /** The options of the rule that applied the loader, which `rule(options)` gives it. */
  getOptions?(): unknown;
  async(): (error: Error | null, code?: string, map?: unknown) => void;
};

type Compilation = { errors?: Error[]; hooks?: { finishModules?: { tap(options: { name: string; stage: number }, callback: () => void): void } } };
type Compiler = {
  watching?: { invalidate(): void };
  hooks?: {
    shouldEmit?: { tap(options: { name: string; stage: number }, callback: (compilation: Compilation) => false | undefined): void };
    done?: { tap(name: string, callback: (stats: { compilation: Compilation }) => void): void };
    watchRun?: { tap(name: string, callback: () => void): void };
    watchClose?: { tap(name: string, callback: () => void): void };
  };
};
const checked = new WeakSet<object>();
const compilers = new WeakSet<object>();
const failed = new WeakSet<object>();

function trackCompiler(compiler: Compiler, finishBuild: (build: object) => boolean): void {
  if (compilers.has(compiler)) return;
  compilers.add(compiler);
  let retry: NodeJS.Timeout | undefined;
  const cancel = () => { if (retry) clearTimeout(retry); retry = undefined; };
  compiler.hooks?.shouldEmit?.tap({ name: "reylo", stage: Number.MIN_SAFE_INTEGER }, (compilation) => checked.has(compilation) && !check(compilation, finishBuild) ? false : undefined);
  compiler.hooks?.done?.tap("reylo", ({ compilation }) => {
    if (!failed.has(compilation) || !compiler.watching) return;
    cancel();
    retry = setTimeout(() => { retry = undefined; compiler.watching?.invalidate(); }, 250).unref();
  });
  compiler.hooks?.watchRun?.tap("reylo", cancel);
  compiler.hooks?.watchClose?.tap("reylo", cancel);
}

function check(compilation: Compilation, finishBuild: (build: object) => boolean): boolean {
  if (failed.has(compilation)) return false;
  if (finishBuild(compilation)) return true;
  const error = new Error("reylo: project or package inputs changed during the build; try again.");
  if (!compilation.errors) throw error;
  failed.add(compilation);
  compilation.errors.push(error);
  return false;
}

/**
 * The rule for webpack's and Rspack's `module.rules`: each `.sql` import becomes a module that runs
 * its statement, and the project's migrations go in the bundle, which `migrate` runs from it. A
 * function, as Reylo's other bundler plugins are, so that options it may take reach the loader.
 */
export function rule(options?: PluginOptions): { test: RegExp; use: string | { loader: string; options: PluginOptions } } {
  const given = pluginOptions(options);
  return { test: /\.sql$|(?:^|[\\/])embedded-migrations\.[jt]s$/, use: Object.keys(given).length ? { loader: "reylo/webpack", options: given } : "reylo/webpack" };
}

export default function reyloSqlLoader(this: LoaderContext, source: string, map?: unknown): void {
  const done = this.async();
  const root = this.rootContext ?? process.cwd();
  // Any other file of the placeholder's name passes through as it is.
  const placeholder = /(?:^|[\\/])embedded-migrations\.[jt]s$/.test(this.resourcePath);
  if (placeholder && !isPlaceholder(this.resourcePath)) return done(null, source, map);
  // The module changes with the database's schema, which is no file a bundler can watch, and the
  // placeholder with a migration added: a cached result, webpack's on disk above all, would outlive
  // either. So the loader runs in every build, and `reylo/.cache/` answers it while the schema is
  // unchanged.
  this.cacheable?.(false);
  // reylo's placeholder takes the project's migrations, for `migrate`.
  if (placeholder) {
    let named: { dir: string; named: boolean };
    try {
      named = migrationsRoot(pluginOptions(this.getOptions?.()), root);
    } catch (error) {
      return done(error as Error);
    }
    tooling(root).then((t) => t.embeddedModule(named.dir, named.named)).then(
      ({ code, watched, dirs, warning, error }) => {
        if (warning) this.emitWarning?.(new Error(warning));
        for (const file of watched) this.addDependency(file);
        // A migration added or removed rebuilds it, as an edit to one does.
        for (const dir of dirs) (this.addContextDependency ?? this.addDependency).call(this, dir);
        if (error !== undefined) return done(new Error(`reylo: ${error}`));
        done(null, code);
      },
      (error: Error) => done(error),
    );
    return;
  }
  // Every rule that matches a file applies to it, so a host's rule that types `.sql` as text or an asset
  // would export this module's code as a string, and no build would fail on it. With a query (`?raw`) such
  // a rule is asking for the file itself. Without one it contradicts Reylo's, and the build says so.
  const type = this._module?.type;
  if (type !== undefined && !type.startsWith("javascript/")) {
    if (this.resourceQuery) return done(null, source, map);
    return done(new Error(`reylo: this file's module type is ${JSON.stringify(type)}, so its import would not be a query. Remove the rule in module.rules that gives it that type, or exclude the file from that rule or from Reylo's.`));
  }
  // The file's own bytes, read strictly (src/sql-text.ts), rather than the host's text of it, which
  // has put U+FFFD in place of a byte that isn't UTF-8.
  let sql: string;
  try {
    sql = readSqlFile(this.resourcePath);
  } catch (error) {
    return done(error as Error);
  }
  tooling(dirname(this.resourcePath)).then((t) => {
    const compilation = this._compilation;
    const finish = compilation?.hooks?.finishModules;
    if (compilation && finish && !checked.has(compilation)) {
      checked.add(compilation);
      if (this._compiler) trackCompiler(this._compiler, t.finishBuild);
      finish.tap({ name: "reylo", stage: Number.MAX_SAFE_INTEGER }, () => {
        check(compilation, t.finishBuild);
      });
    }
    return t.bundledModule(this.resourcePath, sql, compilation);
  }).then(
    (result) => {
      // A new analysis of the statement (the type check's, after a migration) rebuilds the module,
      // and so does a change to the project file or a `.env` file, which the module's text reads.
      for (const file of result.watched) this.addDependency(file);
      for (const file of result.missing) (this.addMissingDependency ?? this.addDependency).call(this, file);
      if ("error" in result) return done(result.error);
      this.addDependency(result.entry);
      done(null, result.code);
    },
    (error: Error) => done(error),
  );
}
