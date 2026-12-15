import { createHash, randomBytes, randomInt } from "node:crypto";
import { accessSync, closeSync, constants, fstatSync, lstatSync, mkdirSync, openSync, realpathSync, unlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";

// A finite set of event paths avoids accumulating a file for each compiler
// process. Collisions cause extra rebuilds, never the loss of an event.
const SLOTS = 16;
const active = new Map<string, number>();
let rotor = randomInt(SLOTS);

/**
 * A directory as TypeScript's watcher names it. TypeScript watches a file's real directory and, in
 * build mode, matches the events it reports against the name the file was given, so a signal is
 * written by its real name or never seen. The real path is TypeScript's own (its osvfs Realpath): on
 * Windows the final path of the open directory, with no 8.3 short name, a subst drive's own volume and
 * links and junctions followed, as `realpathSync.native` gives it; elsewhere links followed. A network
 * path, which TypeScript never reads, stays as written, and so does a local one that resolves to one
 * (a mapped drive), as TypeScript keeps it.
 */
export function watchedPath(dir: string): string {
  if (isNetworkPath(dir)) return dir;
  try {
    const real = process.platform === "win32" ? realpathSync.native(dir) : realpathSync(dir);
    return isNetworkPath(real) ? dir : real;
  } catch {
    return dir;
  }
}

/** Whether Windows may reach a path over the network, as TypeScript tells (UNC, device and object paths, either separator): TypeScript reads and watches no such path. */
export function isNetworkPath(path: string): boolean {
  return /^[\\/][\\/]/.test(path) || /^[\\/]\?\?(?:[\\/]|$)/.test(path);
}

/** The record needs a new sibling and a rename, not just a writable signal file. */
export function recordWritable(record: string): boolean {
  try { accessSync(record, constants.W_OK); } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") return false;
  }
  for (let i = 0; i < SLOTS; i++) {
    const probe = `${record}.${i}.probe`;
    try {
      closeSync(openSync(probe, "wx", 0o600));
      unlinkSync(probe);
      return true;
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "EEXIST") return false;
    }
  }
  return false;
}

/** A fallback probe carries no lease: an empty abandoned probe is safe to remove. */
function fallbackWritable(dir: string): boolean {
  const probe = join(dir, ".probe");
  const remove = () => {
    try {
      const stat = lstatSync(probe);
      if (!stat.isFile() || stat.isSymbolicLink() || stat.nlink !== 1 || stat.size !== 0) return false;
      unlinkSync(probe);
      return true;
    } catch (error) {
      return (error as NodeJS.ErrnoException).code === "ENOENT";
    }
  };
  for (let attempt = 0; attempt < SLOTS; attempt++) {
    try {
      closeSync(openSync(probe, "wx", 0o600));
      return remove();
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "EEXIST" || !remove()) return false;
    }
  }
  return false;
}

function openRegular(path: string, create: boolean): number {
  if (create) {
    try {
      return openSync(path, "wx", 0o600);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "EEXIST") throw error;
    }
  }
  const before = lstatSync(path);
  if (!before.isFile() || before.isSymbolicLink() || before.nlink !== 1) throw new Error("signal is not a private regular file");
  const fd = openSync(path, constants.O_WRONLY | (constants.O_NOFOLLOW ?? 0));
  try {
    const after = fstatSync(fd);
    if (!after.isFile() || after.nlink !== 1 || before.dev !== after.dev || before.ino !== after.ino) throw new Error("signal changed while opening");
    return fd;
  } catch (error) {
    try { closeSync(fd); } catch {}
    throw error;
  }
}

/** Acquire a reusable signal without resetting a path another compiler watches. */
export function mapperSignal(prefix: string, key: string, prepare?: () => void) {
  if (!prepare) mkdirSync(dirname(prefix), { recursive: true });
  prefix = join(watchedPath(dirname(prefix)), basename(prefix));
  rotor = (rotor + randomInt(1, SLOTS)) % SLOTS;
  let hash = rotor;
  for (const char of key) hash = (hash * 33 + char.charCodeAt(0)) >>> 0;
  for (let offset = 0; offset < SLOTS; offset++) {
    const path = `${prefix}.${(hash + offset) % SLOTS}.signal`;
    if (active.has(path) && offset + 1 < SLOTS) continue;
    try {
      // Do not create or reset a signal here: TypeScript may already watch
      // the directory while it refreshes this very project.
      try { closeSync(openRegular(path, false)); } catch (error) {
        if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
      }
      active.set(path, (active.get(path) ?? 0) + 1);
      return {
        path,
        notify() {
          let fd: number | undefined;
          try {
            if (prepare) prepare();
            else mkdirSync(dirname(path), { recursive: true });
            fd = openRegular(path, true);
            writeFileSync(fd, randomBytes(16).toString("hex") + "\n");
          } catch {
            // The watch host can still reopen the project for its other inputs.
          } finally {
            if (fd !== undefined) try { closeSync(fd); } catch {}
          }
        },
        close() {
          const count = active.get(path);
          if (count === 1) active.delete(path);
          else if (count !== undefined) active.set(path, count - 1);
        },
      };
    } catch {
      // Try another slot if a path was replaced or cannot be written.
    }
  }
  throw new Error(`cannot create a mapper signal in ${dirname(prefix)}`);
}

/** A bounded, private fallback when the project's cache is not watchable. */
export function localMapperSignal(record: string, key: string, temp = tmpdir()) {
  const user = String(process.getuid?.() ?? process.env.USERNAME ?? "user");
  const hash = (value: string) => createHash("sha256").update(value).digest("hex");
  const parent = watchedPath(temp);
  const name = `reylo-mapper-${hash(user).slice(0, 16)}`;
  for (let bank = 0; bank < SLOTS; bank++) {
    try {
      const parts = [bank ? `${name}-${bank}` : name, "shared", "watch", "input"];
      const dir = join(parent, ...parts);
      const prepare = () => {
        let path = parent;
        for (const part of parts) {
          path = join(path, part);
          try { mkdirSync(path, { mode: 0o700 }); } catch (error) {
            if ((error as NodeJS.ErrnoException).code !== "EEXIST") throw error;
          }
          const stat = lstatSync(path);
          if (!stat.isDirectory() || stat.isSymbolicLink() || (process.getuid && (stat.uid !== process.getuid() || (stat.mode & 0o077) !== 0))) {
            throw new Error(`mapper signal directory is not private: ${path}`);
          }
        }
      };
      prepare();
      const prefix = join(dir, "signal");
      if (!fallbackWritable(dir)) throw new Error(`mapper signal directory is not writable: ${dir}`);
      return mapperSignal(prefix, `${record}\0${key}`, prepare);
    } catch {
      // A damaged or inaccessible bank must not disable every other project.
    }
  }
  throw new Error(`cannot create a private mapper signal in ${parent}`);
}
