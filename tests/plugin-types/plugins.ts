// The bundler plugins held to each bundler's own plugin type, compiled as an app's project is (by
// `nub run typecheck`, with this directory's tsconfig.json): the root's exactOptionalPropertyTypes
// lets through a result shape Bun refuses without it.
import type { BunPlugin } from "bun";
import type { Plugin } from "esbuild";
import reylo from "../../src/esbuild.ts";

reylo() satisfies Plugin;
reylo() satisfies BunPlugin;
Bun.plugin(reylo());
