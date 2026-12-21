// The bundler plugins held to each bundler's own plugin type, compiled as an app's project is (by
// `nub run typecheck`, with this directory's tsconfig.json): the root's exactOptionalPropertyTypes
// lets through a result shape Bun refuses without it.
import type { BunPlugin } from "bun";
import type { Plugin } from "esbuild";
import reylo from "../../src/esbuild.ts";

reylo() satisfies Plugin;
reylo() satisfies BunPlugin;
Bun.plugin(reylo());

// A wrapper that hands Bun reylo's results as Bun 1.5 takes them, telling a failure from a module
// by its missing contents.
const sql = reylo();
export const wrapped: BunPlugin = { name: sql.name, setup(build) {
  sql.setup({
    initialOptions: { absWorkingDir: process.cwd() },
    onStart: (callback) => void build.onStart(callback),
    onEnd: (callback) => void build.onEnd(() => callback()),
    onLoad: (options, callback) => void build.onLoad(options, async (args) => {
      const result = await callback(args);
      if (result === undefined) return undefined;
      if (result.contents === undefined) return { errors: result.errors, warnings: result.warnings };
      return { contents: result.contents, loader: result.loader, warnings: result.warnings };
    }),
  });
} };

// A builder that takes esbuild's initialOptions without Bun's config is esbuild's, whose failures
// are results: one whose onLoad takes only a module is refused.
declare const moduleOnly: { onLoad(options: { filter: RegExp }, callback: (args: { path: string }) => Promise<{ contents: string; loader?: "js" } | undefined>): void };
// @ts-expect-error
reylo().setup({ initialOptions: {}, onLoad: moduleOnly.onLoad });
reylo().setup({ initialOptions: {}, config: {}, onLoad: moduleOnly.onLoad });
reylo().setup({ onLoad: moduleOnly.onLoad });
