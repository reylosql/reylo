// One preload for every runtime: `node --import reylo/register`, `nub --import reylo/register`,
// `bun --preload reylo/register` (or bunfig.toml). It is the build step for code that runs
// unbundled: each `.sql` file becomes its module (`src/loader.ts`) as it loads, from `reylo/.cache/` or
// the database. Node's load hook (module.registerHooks) and Bun's plugin under `require()` must
// answer synchronously, while the analysis waits on the database, so they ask `src/bridge.ts`,
// which blocks on a worker thread.
import type { LoadFnOutput, LoadHookSync } from "node:module";
import { workerData } from "node:worker_threads";
import { sqlModuleSync } from "./bridge.ts";

declare const Bun: undefined | { plugin(p: { name: string; setup(build: { onLoad(o: { filter: RegExp }, cb: (args: { path: string }) => { loader: string; contents: string }): void }): void }): void };

// The worker inherits the preload; it loads no `.sql` file itself.
if (!(workerData as { reyloWorker?: boolean } | null)?.reyloWorker) {
  if (typeof Bun !== "undefined") {
    Bun.plugin({
      name: "reylo-sql",
      setup(build) {
        build.onLoad({ filter: /\.sql$/ }, (args) => ({ loader: "js", contents: sqlModuleSync(args.path, true) }));
      },
    });
  } else {
    const { registerHooks } = await import("node:module");
    const { fileURLToPath } = await import("node:url");
    const { readFileSync } = await import("node:fs");
    // In 24.0.0 to 24.11.0 and in 25.0, any load hook takes imported CommonJS away from Node's
    // CommonJS loader: the file's `require` has no cache and can't load an ES module, as a `.sql`
    // file is, and Node refuses the file where an asynchronous hook, as tsx registers there, gives no
    // source for it (nodejs/node#57327). "commonjs-sync" is those releases' name for a file the
    // CommonJS loader runs, so CommonJS loads as it does with no hook. Later releases do that
    // themselves, and never see the name.
    const takesCommonJS = /^(24\.(\d|10)\.|24\.11\.0$|25\.0\.)/.test(process.versions.node);
    const keepCommonJS: LoadHookSync = (url, context, nextLoad) => {
      let loaded: LoadFnOutput;
      try {
        loaded = nextLoad(url, context);
      } catch (e) {
        const noSource = /"source" from the "load" hook but got (null|undefined)\.$/.test((e as Error).message);
        if (!noSource || (context.format ?? "commonjs") !== "commonjs" || !url.startsWith("file:")) throw e;
        loaded = { format: "commonjs", source: readFileSync(fileURLToPath(url)) };
      }
      // A Buffer is the file as Node read it. Another hook's own source stays as that hook gave it,
      // and a file under `require` is with the CommonJS loader already, which knows no such name.
      const moved = loaded.format === "commonjs" && Buffer.isBuffer(loaded.source) && [...context.conditions].includes("import");
      return moved ? { ...loaded, format: "commonjs-sync" } : loaded;
    };
    registerHooks({
      load(url, context, nextLoad) {
        if (!url.endsWith(".sql")) return takesCommonJS ? keepCommonJS(url, context, nextLoad) : nextLoad(url, context);
        return { format: "module", source: sqlModuleSync(fileURLToPath(url), true), shortCircuit: true };
      },
    });
  }
}
