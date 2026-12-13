import { statSync } from "node:fs";

export type FileStamp = { identity: string; version: string };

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
