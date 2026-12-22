// The Bun plugin, for `Bun.build({ plugins })` and `Bun.plugin`. A load that fails throws, which
// every Bun reports as it is, where a result with only errors is refused before Bun 1.5. Bun's
// runtime plugin answers `import` through it; `require()` needs a synchronous answer, which
// `reylo/register` gives.
import { readFileSync } from "node:fs";
import { dirname } from "node:path";
import { isPlaceholder } from "./placeholder.ts";
import { migrationsRoot, pluginOptions, type PluginOptions } from "./plugin-options.ts";
import { readSqlFile } from "./sql-text.ts";
import { releaseConnections, tooling } from "./tooling-loader.ts";

type Build = {
  /** A wrapper's, to name the build's root; without it, that is the working directory. */
  initialOptions?: { absWorkingDir?: string };
  /** Bun.build's names its entry points; Bun's dev server's doesn't, and Bun.plugin's has none. */
  config?: { entrypoints?: unknown };
  onLoad(options: { filter: RegExp }, callback: (args: { path: string }) => Promise<{ contents: string; loader: "js" | "ts" } | undefined>): void;
  /** Bun.build's and its dev server's. */
  onEnd?(callback: () => Promise<void>): void;
};

export default function reylo(options?: PluginOptions) {
  const given = pluginOptions(options);
  return {
    name: "reylo",
    setup(build: Build) {
      const root = build.initialOptions?.absWorkingDir ?? process.cwd();
      // Bun sets the plugin up once for each Bun.build, whose modules must read one version of the
      // project, and once for all of a dev server's, whose project may change between them.
      const compilation = build.config?.entrypoints ? {} : undefined;
      let used = false;
      build.onLoad({ filter: /\.sql$/ }, async ({ path }) => {
        used = true;
        const result = await (await tooling(dirname(path))).bundledModule(path, readSqlFile(path), root, compilation);
        if ("error" in result) throw result.error;
        return { contents: result.code, loader: "js" };
      });
      // reylo's placeholder takes the project's migrations, for `migrate`.
      build.onLoad({ filter: /embedded-migrations\.[jt]s$/ }, async ({ path }) => {
        // Before Bun 1.5, Bun.plugin refuses an undefined result, so it is given the file itself.
        if (!isPlaceholder(path)) return build.onEnd ? undefined : { contents: readFileSync(path, "utf8"), loader: path.endsWith("ts") ? "ts" : "js" };
        const { dir, named } = migrationsRoot(given, root);
        const { code, warning, error } = await (await tooling(root)).embeddedModule(dir, named);
        if (error !== undefined) throw new Error(`reylo: ${error}`);
        if (warning) console.warn(`reylo: ${warning}`);
        return { contents: code, loader: "js" };
      });
      build.onEnd?.(async () => {
        await releaseConnections();
        if (used && compilation && !(await tooling()).finishBuild(compilation)) throw new Error("reylo: project or package inputs changed during the build; try again.");
      });
    },
  };
}
