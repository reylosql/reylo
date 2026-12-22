// The esbuild plugin, which is also a Bun plugin: `Bun.build({ plugins })` and `Bun.plugin` take
// the same `setup(build)` object, with the same `onLoad` filter and the same `{ contents, loader }`
// result. Bun's runtime plugin answers `import` through it; `require()` needs a synchronous
// answer, which `reylo/register` gives.
import { readSqlFile } from "./sql-text.ts";
import { existsSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { isPlaceholder } from "./placeholder.ts";
import { releaseConnections, tooling } from "./tooling-loader.ts";
import { migrationsRoot, pluginOptions, type PluginOptions } from "./plugin-options.ts";

type Messages = { warnings?: { text: string }[] };
type Module = Messages & { contents: string; loader: "js"; errors?: never; watchFiles?: string[]; watchDirs?: string[] };
// A load that failed, with the files whose edit may fix it.
type Failed = Messages & { error: Error; watchFiles: string[]; watchDirs?: string[] };
// The same failure as esbuild takes it, with no module, so that a missing `contents` tells it apart.
type Failure = Messages & { contents?: never; loader?: never; errors: { text: string }[]; watchFiles: string[]; watchDirs?: string[] };

type Hooks = {
  onStart?(callback: () => void): void;
  /** esbuild's and Bun.build's; Bun's runtime plugin has none. */
  onEnd?(callback: () => Promise<void>): void;
  onDispose?(callback: () => void): void;
};
/** esbuild's, which takes a failure as a result and watches its files for the edit that fixes it. */
type EsbuildBuild = Hooks & {
  /** The build's root is its working directory. */
  initialOptions: { absWorkingDir?: string };
  config?: undefined;
  onLoad(options: { filter: RegExp }, callback: (args: { path: string }) => Promise<Module | Failure | undefined>): void;
};
/** Bun's, Bun.build's and Bun.plugin's, which take a failure as a thrown error. Bun.build passes
 * esbuild's initialOptions too, but before Bun 1.5 answers a result without contents with its own
 * error in place of the failure's. */
type BunBuild = Hooks & {
  onLoad(options: { filter: RegExp }, callback: (args: { path: string }) => Promise<Module | undefined>): void;
} & (
  // Bun.plugin's, and Bun.build's as its types declare it.
  | { initialOptions?: undefined; config?: object }
  // Bun.build's as it runs, whose config tells it from esbuild's.
  | { initialOptions: { absWorkingDir?: string }; config: object }
);
type Build = EsbuildBuild | BunBuild;
// One signature per builder, so that each takes the plugin with its own result type, and an object
// written for either is typed by its signature.
type Setup = { (build: EsbuildBuild): void; (build: BunBuild): void };

function isEsbuild(build: Build): build is EsbuildBuild {
  return build.initialOptions !== undefined && !("config" in build);
}

export default function reylo(options?: PluginOptions): { name: string; setup: Setup } {
  const given = pluginOptions(options);
  return {
    name: "reylo",
    setup(build: Build) {
      let compilation: object | undefined;
      let signalDir: string | undefined;
      let signal: string | undefined;
      let signalAttempted = false;
      let retry: NodeJS.Timeout | undefined;
      let sequence = 0;
      let used = false;
      function clearSignal() {
        if (signalDir) try { rmSync(signalDir, { recursive: true, force: true }); } catch {}
        signalDir = undefined;
        signal = undefined;
      }
      // Only a build whose onDispose took gets a retry signal, since nothing else would remove it:
      // Bun.build before Bun 1.5 has an onDispose that throws.
      let disposable = false;
      try {
        build.onDispose?.(() => {
          if (retry) clearTimeout(retry);
          clearSignal();
        });
        disposable = build.onDispose !== undefined;
      } catch {}
      function onLoad(filter: RegExp, load: (path: string) => Promise<Module | Failed | undefined>) {
        if (isEsbuild(build)) {
          build.onLoad({ filter }, async ({ path }) => {
            const result = await load(path);
            if (!result || !("error" in result)) return result;
            const { error, ...rest } = result;
            return { errors: [{ text: error.message }], ...rest };
          });
        } else {
          build.onLoad({ filter }, async ({ path }) => {
            const result = await load(path);
            if (result && "error" in result) throw result.error;
            return result;
          });
        }
      }
      build.onStart?.(() => {
        if (retry) clearTimeout(retry);
        retry = undefined;
        if (signal && !existsSync(signal)) clearSignal();
        compilation = {};
        used = false;
        signalAttempted = !!signal;
      });
      onLoad(/\.sql$/, async (path) => {
        used = true;
        let retryWarning: { text: string }[] | undefined;
        // An event after onEnd makes esbuild's watch rebuild even when the edit preceded
        // installation of its first set of watches.
        if (disposable && !signalAttempted) {
          signalAttempted = true;
          let dir: string | undefined;
          try {
            dir = mkdtempSync(join(tmpdir(), "reylo-esbuild-"));
            const path = join(dir, "build.signal");
            writeFileSync(path, "0\n");
            signalDir = dir;
            signal = path;
          } catch {
            if (dir) try { rmSync(dir, { recursive: true, force: true }); } catch {}
            retryWarning = [{ text: "reylo: cannot create a watch retry signal; a rejected watch build may need another edit to restart." }];
          }
        }
        const result = await (await tooling(dirname(path))).bundledModule(path, readSqlFile(path), build.initialOptions?.absWorkingDir ?? process.cwd(), compilation);
        // In watch mode a new analysis of the statement (the type check's, after a migration)
        // rebuilds the module, and so does a change to the project file or a `.env` file.
        const watchFiles = [...result.watched, ...result.missing, ...(signal ? [signal] : [])];
        if ("error" in result) return { error: result.error, watchFiles, ...(retryWarning && { warnings: retryWarning }) };
        return { contents: result.code, loader: "js", watchFiles: [result.entry, ...watchFiles], watchDirs: result.directories, ...(retryWarning && { warnings: retryWarning }) };
      });
      // reylo's placeholder takes the project's migrations, for `migrate`.
      onLoad(/embedded-migrations\.[jt]s$/, async (path) => {
        if (!isPlaceholder(path)) return undefined;
        const root = build.initialOptions?.absWorkingDir ?? process.cwd();
        const { dir, named } = migrationsRoot(given, root);
        const { code, watched, dirs, warning, error } = await (await tooling(root)).embeddedModule(dir, named);
        // In watch mode a migration added or removed rebuilds it, as an edit to one does.
        if (error !== undefined) return { error: new Error(`reylo: ${error}`), watchFiles: watched, watchDirs: dirs };
        return { contents: code, loader: "js", watchFiles: watched, watchDirs: dirs, ...(warning && { warnings: [{ text: warning }] }) };
      });
      build.onEnd?.(async () => {
        const current = used ? compilation : undefined;
        await releaseConnections();
        const valid = !current || (await tooling()).finishBuild(current);
        if (!valid) {
          if (signal) {
            const path = signal;
            const notify = (delay: number) => {
              retry = setTimeout(() => {
                try { writeFileSync(path, `${++sequence}\n`); } catch {
                  if (existsSync(path)) { notify(Math.min(delay * 2, 30_000)); return; }
                  if (signal === path) clearSignal();
                  retry = undefined;
                  return;
                }
                notify(Math.min(delay * 2, 30_000));
              }, delay).unref();
            };
            notify(250);
          }
          throw new Error("reylo: project or package inputs changed during the build; try again.");
        }
      });
    },
  };
}
