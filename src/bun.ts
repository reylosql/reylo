// The Bun plugin, for `Bun.build({ plugins })` and `Bun.plugin`. A load that fails throws, which
// every Bun reports as it is, where a result with only errors is refused before Bun 1.5. Bun's
// runtime plugin answers `import` through it; `require()` needs a synchronous answer, which
// `reylo/register` gives.
import { dirname } from "node:path";
import { isPlaceholder } from "./placeholder.ts";
import { migrationsRoot, pluginOptions, type PluginOptions } from "./plugin-options.ts";
import { readSqlFile } from "./sql-text.ts";
import { releaseConnections, tooling } from "./tooling-loader.ts";

type Build = {
  /** A wrapper's, to name the build's root; without it, that is the working directory. */
  initialOptions?: { absWorkingDir?: string };
  /** Bun.build's, as onEnd is; Bun's runtime plugin has neither. */
  onStart?(callback: () => void): void;
  onLoad(options: { filter: RegExp }, callback: (args: { path: string }) => Promise<{ contents: string; loader: "js"; warnings?: { text: string }[] } | undefined>): void;
  onEnd?(callback: () => Promise<void>): void;
};

export default function reylo(options?: PluginOptions) {
  const given = pluginOptions(options);
  return {
    name: "reylo",
    setup(build: Build) {
      const root = build.initialOptions?.absWorkingDir ?? process.cwd();
      let compilation: object | undefined;
      let used = false;
      build.onStart?.(() => {
        compilation = {};
        used = false;
      });
      build.onLoad({ filter: /\.sql$/ }, async ({ path }) => {
        used = true;
        const result = await (await tooling(dirname(path))).bundledModule(path, readSqlFile(path), root, compilation);
        if ("error" in result) throw result.error;
        return { contents: result.code, loader: "js" };
      });
      // reylo's placeholder takes the project's migrations, for `migrate`.
      build.onLoad({ filter: /embedded-migrations\.[jt]s$/ }, async ({ path }) => {
        if (!isPlaceholder(path)) return undefined;
        const { dir, named } = migrationsRoot(given, root);
        const { code, warning, error } = await (await tooling(root)).embeddedModule(dir, named);
        if (error !== undefined) throw new Error(`reylo: ${error}`);
        return { contents: code, loader: "js", ...(warning && { warnings: [{ text: warning }] }) };
      });
      build.onEnd?.(async () => {
        const current = used ? compilation : undefined;
        await releaseConnections();
        if (current && !(await tooling()).finishBuild(current)) throw new Error("reylo: project or package inputs changed during the build; try again.");
      });
    },
  };
}
