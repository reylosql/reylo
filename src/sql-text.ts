// A `.sql` file's text, read as the `reylo` binary reads one (Rust's `read_to_string`): UTF-8, or
// refused. Node's own `readFileSync(path, "utf8")` puts U+FFFD in place of a byte that isn't
// UTF-8, so a Latin-1 file would be typed and run as a statement the file doesn't hold. Every host
// that reads a `.sql` file from disk (a query, a migration, `schema.sql`) reads it here. A byte
// order mark is kept, for the engine to read as it reads one.
import { readFileSync } from "node:fs";

const utf8 = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });

/** `bytes` as UTF-8, or an error naming `path`. */
export function sqlText(bytes: Uint8Array, path: string): string {
  try {
    return utf8.decode(bytes);
  } catch {
    throw new Error(`${path} is not UTF-8: save it as UTF-8`);
  }
}

/** The text of the `.sql` file at `path`, or an error where it can't be read or isn't UTF-8. */
export function readSqlFile(path: string): string {
  return sqlText(readFileSync(path), path);
}
