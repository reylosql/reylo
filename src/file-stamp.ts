import { readdirSync, statSync } from "node:fs";

export type FileStamp = { identity: string; version: string };

/** A build writing ordinary files in a workspace must not change its listing. */
export function listedChildren(dir: string): string | undefined {
  try {
    return JSON.stringify(readdirSync(dir, { withFileTypes: true }).filter((e) => e.isDirectory()).map((e) => e.name).sort());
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
