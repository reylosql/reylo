import { readdirSync, realpathSync, statSync } from "node:fs";
import { basename, dirname, join, resolve } from "node:path";

export type FileStamp = { identity: string; version: string };

/** Workspace discovery does not descend into dependencies, build output or hidden directories. */
export function workspaceDirectory(name: string): boolean {
  return !name.startsWith(".") && !SKIPPED.has(name);
}

const SKIPPED = new Set(["node_modules", "dist", "build", "out", "target", "coverage"]);

/** Watchers may name the same input through different symlinks or Windows short names.
 * Resolve a missing input through its nearest existing ancestor. */
export function canonical(path: string): string {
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

/** A build writing ordinary files in a workspace must not change its listing. */
export function listedChildren(dir: string): string | undefined {
  try {
    return JSON.stringify(readdirSync(dir, { withFileTypes: true }).filter((e) => e.isDirectory() && workspaceDirectory(e.name)).map((e) => e.name).sort());
  } catch {
    return undefined;
  }
}

/** Discovery and watchers compare the same snapshot. A rename can replace the
 * object at a path, while an edit changes its version without replacing it. */
export function stamp(path: string): FileStamp | undefined {
  try {
    const s = statSync(path, { bigint: true, throwIfNoEntry: false });
    if (!s) return undefined;
    const identity = `${s.dev}:${s.ino}`;
    return { identity, version: `${identity}:${s.size}:${s.mtimeNs}:${s.ctimeNs}` };
  } catch {
    return undefined;
  }
}
