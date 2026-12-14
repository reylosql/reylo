import { createHash, randomBytes, randomInt } from "node:crypto";
import { accessSync, closeSync, constants, fstatSync, lstatSync, mkdirSync, openSync, realpathSync, unlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";

// A finite set of event paths avoids accumulating a file for each compiler
// process. Collisions cause extra rebuilds, never the loss of an event.
const SLOTS = 16;
const active = new Map<string, number>();
let rotor = randomInt(SLOTS);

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

function openRegular(path: string, create: boolean): number {
  if (create) {
    try {
      return openSync(path, "wx", 0o600);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "EEXIST") throw error;
    }
  }
  const before = lstatSync(path);
  if (!before.isFile() || before.isSymbolicLink()) throw new Error("signal is not a regular file");
  const fd = openSync(path, constants.O_WRONLY | (constants.O_NOFOLLOW ?? 0));
  try {
    const after = fstatSync(fd);
    if (!after.isFile() || before.dev !== after.dev || before.ino !== after.ino) throw new Error("signal changed while opening");
    return fd;
  } catch (error) {
    try { closeSync(fd); } catch {}
    throw error;
  }
}

/** Acquire a reusable signal without resetting a path another compiler watches. */
export function mapperSignal(prefix: string, key: string) {
  mkdirSync(dirname(prefix), { recursive: true });
  prefix = join(realpathSync(dirname(prefix)), basename(prefix));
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
            mkdirSync(dirname(path), { recursive: true });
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
  let dir = realpathSync(temp);
  for (const part of [`reylo-mapper-${hash(user).slice(0, 16)}`, "shared", "watch", "input"]) {
    dir = join(dir, part);
    try { mkdirSync(dir, { mode: 0o700 }); } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "EEXIST") throw error;
    }
    const stat = lstatSync(dir);
    if (!stat.isDirectory() || stat.isSymbolicLink() || (process.getuid && (stat.uid !== process.getuid() || (stat.mode & 0o077) !== 0))) {
      throw new Error(`mapper signal directory is not private: ${dir}`);
    }
  }
  return mapperSignal(join(dir, "signal"), `${record}\0${key}`);
}
