// reylo's own placeholder for the migrations `migrate` runs from a bundle (src/embedded-migrations.ts),
// which every bundler adapter fills with the project's (src/embedded-module.ts). Matched by its name
// and its package, the nearest package.json named `reylo`, so that no file of the project's by that
// name is touched, while every copy of reylo an install holds is filled, as pnpm makes one for each
// set of its optional peers, and a reylo reached through a link (a workspace's, a lab's) is too.
import { existsSync, readFileSync } from "node:fs";
import { basename, dirname, join } from "node:path";

const packages = new Map<string, boolean>();

/** Whether the file at `path`, a path with no query, is reylo's placeholder. */
export function isPlaceholder(path: string): boolean {
  if (!/^embedded-migrations\.[jt]s$/.test(basename(path))) return false;
  // The package holds it in src/, in a checkout and in the package alike.
  const dir = dirname(dirname(path));
  let reylo = packages.get(dir);
  if (reylo === undefined) {
    const manifest = join(dir, "package.json");
    try {
      reylo = existsSync(manifest) && (JSON.parse(readFileSync(manifest, "utf8")) as { name?: unknown }).name === "reylo";
    } catch {
      reylo = false;
    }
    packages.set(dir, reylo);
  }
  return reylo;
}
