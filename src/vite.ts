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
import { existsSync, readFileSync, realpathSync } from "node:fs";
import { basename, dirname, isAbsolute, join, resolve } from "node:path";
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

export default function reylo() {
  // The project whose migrations the bundle carries: Vite's root, else the working directory.
  let root = process.cwd();
  // Each directory a placeholder lists, by its canonical path, to the placeholders that list it: an
  // entry added to or removed from it changes them.
  const listers = new Map<string, Set<string>>();
  return {
    name: "reylo",
    enforce: "pre" as const,
    configResolved(config: { root: string }) {
      root = config.root;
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
      async handler(this: { addWatchFile(id: string): void; warn(message: string): void }, id: string) {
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
        const { code, entry, watched } = await (await tooling(dirname(id))).sqlModule(id, readSqlFile(id), root);
        // A new analysis of the statement (the type check's, after a migration) rebuilds the module,
        // and so does a change to the project file or a `.env` file, which the module's text reads.
        for (const file of [entry, ...watched]) this.addWatchFile(file);
        return { code, map: null };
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
    configureServer(server: { watcher: { on(event: "add" | "unlink" | "addDir" | "unlinkDir", listener: (path: string) => void): unknown; emit(event: "change", path: string): boolean } }) {
      const listed = (path: string) => {
        const placeholders = listers.size ? listers.get(canonical(dirname(path))) : undefined;
        for (const placeholder of placeholders ?? []) server.watcher.emit("change", placeholder);
      };
      for (const event of ["add", "unlink", "addDir", "unlinkDir"] as const) server.watcher.on(event, listed);
    },
    async buildEnd() {
      await releaseConnections();
    },
  };
}
