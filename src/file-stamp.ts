import { readdirSync, statSync } from "node:fs";

export type FileStamp = { identity: string; version: string };

/** Workspace discovery does not descend into dependencies, build output or hidden directories. */
export function workspaceDirectory(name: string): boolean {
  return !name.startsWith(".") && !SKIPPED.has(name);
}

const SKIPPED = new Set(["node_modules", "dist", "build", "out", "target", "coverage"]);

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
