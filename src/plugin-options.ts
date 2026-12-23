// What every Reylo bundler plugin takes, read in one place, so that each adapter takes the same
// options and refuses the same mistakes: Vite, Rollup and Rolldown (src/vite.ts), esbuild
// (src/esbuild.ts), Bun (src/bun.ts), webpack and Rspack (src/webpack.ts), Turbopack (src/turbopack.ts) and Next.js
// (src/next.ts).
import { resolve } from "node:path";

export type PluginOptions = {
  /**
   * A directory in the project whose migrations the bundle embeds for `migrate(client)`: the
   * project's directory, or any directory in it. A relative path is from the build's root. Without
   * it, the project is the one the build's root is in, and a build in a project with no migrations
   * embeds none; with it, a project with no migrations fails the build.
   */
  project?: string;
};

/** `options` as a plugin was given them, refused where a key or a value isn't one it takes. */
export function pluginOptions(options: unknown): PluginOptions {
  if (options === undefined || options === null) return {};
  if (typeof options !== "object" || Array.isArray(options)) throw new TypeError("reylo: a bundler plugin takes an object of options, such as { project: \"../db\" }");
  for (const [key, value] of Object.entries(options)) {
    if (key !== "project") throw new TypeError(`reylo: a bundler plugin takes no ${JSON.stringify(key)} option; it takes project, a directory in the project whose migrations the bundle embeds`);
    if (value !== undefined && (typeof value !== "string" || value === "")) throw new TypeError("reylo: the project option is a directory in the project whose migrations the bundle embeds, as a path");
  }
  return options as PluginOptions;
}

/** The directory whose project's migrations a build at `root` embeds, and whether an option named it. */
export function migrationsRoot(options: PluginOptions, root: string): { dir: string; named: boolean } {
  return options.project === undefined ? { dir: root, named: false } : { dir: resolve(root, options.project), named: true };
}
