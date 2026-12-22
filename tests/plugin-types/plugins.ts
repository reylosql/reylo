// The bundler plugins held to each bundler's own plugin type, compiled as an app's project is (by
// `nub run typecheck`, with this directory's tsconfig.json): the root's exactOptionalPropertyTypes
// lets through a result shape Bun refuses without it.
import type { BunPlugin } from "bun";
import type { Plugin } from "esbuild";
import bun from "../../src/bun.ts";
import esbuild from "../../src/esbuild.ts";

esbuild() satisfies Plugin;
bun() satisfies BunPlugin;
Bun.plugin(bun());

// A wrapper needs to pass on no more of Bun's builder than its onLoad.
export const wrapped: BunPlugin = { name: "wrapped", setup(build) {
  bun().setup({ initialOptions: { absWorkingDir: process.cwd() }, onLoad: (options, callback) => void build.onLoad(options, callback) });
} };
