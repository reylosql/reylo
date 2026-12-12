// A webpack-style loader, for webpack 5, Rspack and Next.js with Turbopack, which take loaders
// (not plugins) for a file type. Turbopack takes the same function as `reylo/turbopack`
// (`src/turbopack.ts`), so that each host's config names its own host:
//   webpack / Rspack:  import { rule } from "reylo/webpack"; module.rules: [rule()]
//   Turbopack:         turbopack: { rules: { "*.sql": { loaders: ["reylo/turbopack"], as: "*.js" } } }
// Besides a `.sql` file, it fills reylo's placeholder module with the project's migrations, which
// `migrate` runs from the bundle (src/embedded-migrations.ts); `withReylo` gives Next.js both rules.
import { dirname } from "node:path";
import { isPlaceholder } from "./placeholder.ts";
import { readSqlFile } from "./sql-text.ts";
import { tooling } from "./tooling-loader.ts";

type LoaderContext = {
  resourcePath: string;
  /** The directory the build takes as its root, webpack's `context` (Turbopack's project root): the app whose drivers a module passes. */
  rootContext?: string;
  _compilation?: object;
  addDependency(file: string): void;
  addMissingDependency?(file: string): void;
  /** A directory whose files, added or removed, rebuild the module; absent on a host that has none. */
  addContextDependency?(dir: string): void;
  /** A warning the build prints; absent on a host that has none. */
  emitWarning?(warning: Error): void;
  /** Absent on a host that keeps no result of a loader. */
  cacheable?(flag: boolean): void;
  async(): (error: Error | null, code?: string, map?: unknown) => void;
};

/**
 * The rule for webpack's and Rspack's `module.rules`: each `.sql` import becomes a module that runs
 * its statement, and the project's migrations go in the bundle, which `migrate` runs from it. A
 * function, as Reylo's other bundler plugins are, so that options it may take reach the loader.
 */
export function rule(): { test: RegExp; use: string } {
  return { test: /\.sql$|(?:^|[\\/])embedded-migrations\.[jt]s$/, use: "reylo/webpack" };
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
    tooling(root).then((t) => t.embeddedModule(root)).then(
      ({ code, watched, dirs, warning }) => {
        if (warning) this.emitWarning?.(new Error(warning));
        for (const file of watched) this.addDependency(file);
        // A migration added or removed rebuilds it, as an edit to one does.
        for (const dir of dirs) (this.addContextDependency ?? this.addDependency).call(this, dir);
        done(null, code);
      },
      (error: Error) => done(error),
    );
    return;
  }
  // The file's own bytes, read strictly (src/sql-text.ts), rather than the host's text of it, which
  // has put U+FFFD in place of a byte that isn't UTF-8.
  let sql: string;
  try {
    sql = readSqlFile(this.resourcePath);
  } catch (error) {
    return done(error as Error);
  }
  tooling(dirname(this.resourcePath)).then((t) => t.bundledModule(this.resourcePath, sql, root, this._compilation)).then(
    (result) => {
      // A new analysis of the statement (the type check's, after a migration) rebuilds the module,
      // and so does a change to the project file or a `.env` file, which the module's text reads.
      for (const file of result.watched) this.addDependency(file);
      for (const file of result.missing) (this.addMissingDependency ?? this.addDependency).call(this, file);
      for (const dir of result.directories) this.addDependency(dir);
      if ("error" in result) return done(result.error);
      this.addDependency(result.entry);
      done(null, result.code);
    },
    (error: Error) => done(error),
  );
}
