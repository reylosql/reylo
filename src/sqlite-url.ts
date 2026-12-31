// What a SQLite URL names: its file, and the options SQLite takes from its query. The type check
// (src/project.ts) and the app's own client (src/sqlite.ts) both read a URL here, and the engine as
// they do (engine/core/src/url.rs), held to its cases.
import { isAbsolute, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";

/**
 * Why a `file://` URL names no file Node reads, as `reylo analyze` says it (`file_url_path` in
 * engine/native/src/project.rs), or undefined where it names one or is no `file://` URL.
 */
export function sqliteUrlProblem(url: string): string | undefined {
  if (!/^file:\/\//i.test(url)) return undefined;
  try {
    fileURLToPath(url);
    return undefined;
  } catch (e) {
    const { code, message } = e as NodeJS.ErrnoException;
    if (code === "ERR_INVALID_FILE_URL_HOST") return `its host must be localhost or empty, not ${/^file:\/\/([^/?#]*)/.exec(url)![1]}`;
    if (code === "ERR_INVALID_FILE_URL_PATH") return /absolute/.test(message) ? "its path must be absolute, with a drive letter" : "its path encodes a separator";
    return message;
  }
}

/**
 * The file a SQLite URL names, a relative one resolved against baseDir, or `:memory:` for the
 * in-memory database (`sqlite_path` in engine/core/src/url.rs; both are held to
 * sqlite-url-cases.json): the query and the fragment are no part of the path, which is
 * percent-decoded, and `:memory:` under any scheme, or a `mode=memory` option, is the in-memory database.
 * A `..` stays as written, for the system to resolve: it follows a link before the `..` after it, so
 * that the file is the one the app's own driver, the binary and the migrations open.
 */
export function sqlitePath(url: string, baseDir: string): string {
  const raw = writtenPath(url);
  if (raw === ":memory:" || isAbsolute(raw)) return raw;
  // Windows takes a `..` from the text itself, as `resolve` does, which also reads a path that names a drive alone (`C:app.db`).
  return process.platform === "win32" ? resolve(baseDir, raw) : under(resolve(baseDir), segments(raw));
}

/** The path a SQLite URL writes, decoded, or `:memory:`. */
export function writtenPath(url: string): string {
  const [written, query] = queryOf(url);
  if (query.split("&").includes("mode=memory")) return ":memory:";
  const unusable = sqliteUrlProblem(url);
  if (unusable) throw new Error(`Cannot read the SQLite URL ${url}: ${unusable}.`);
  if (!/^file:\/\//i.test(url)) return percentDecode(written.replace(/^(file|sqlite):(\/\/)?/i, ""));
  // A URL's parser takes the `.` and `..` segments from the text, so each of their dots is given to it
  // behind a NUL, and a NUL the URL writes behind another, which keeps a path no file has from naming one.
  const dots = /(?<=[/\\])(?:\.|%2e){1,2}(?=[/\\?#]|$)/gi;
  const kept = url.replace(/%00|\0/g, "%00%00").replace(dots, (segment) => segment.replace(/\.|%2e/gi, "%00."));
  return fileURLToPath(kept).replace(/\0([\0.])/g, "$1");
}

/** A path's segments, without its `.` ones and repeated separators. */
export function segments(path: string): string[] {
  return path.split(sep === "\\" ? /[\\/]/ : "/").filter((part) => part !== "" && part !== ".");
}

/** `parts` below `dir`, each `..` among them kept, which `join` would take from the text. */
export function under(dir: string, parts: string[]): string {
  return parts.reduce((path, part) => `${path.endsWith(sep) ? path : path + sep}${part}`, dir);
}

/**
 * What an analysis opens for a SQLite URL (`sqlite_target` in engine/core/src/url.rs): the file
 * `sqlitePath` names, as a SQLite URI that carries the URL's query, which SQLite reads as its own
 * options (`immutable=1`, `vfs=…`, `cache=…`), where it has one; the path alone otherwise. A `mode`
 * is `ro` whatever it asks, since an analysis only reads, and what it asks for the app's own client
 * (`reylo/sqlite`), which passes `asked`.
 */
export function sqliteTarget(url: string, baseDir: string, asked = false): string {
  const path = sqlitePath(url, baseDir);
  const query = queryOf(url)[1];
  if (!query || path === ":memory:") return path;
  const options = query.split("&").filter(Boolean).map((o) => (o.startsWith("mode=") && !asked ? "mode=ro" : o));
  const slashed = path.replaceAll("\\", "/");
  const encoded = Array.from(new TextEncoder().encode(slashed), (b) => (/[A-Za-z0-9\-._~/:]/.test(String.fromCharCode(b)) ? String.fromCharCode(b) : `%${b.toString(16).toUpperCase().padStart(2, "0")}`)).join("");
  return `file://${slashed.startsWith("/") ? "" : "/"}${encoded}?${options.join("&")}`;
}

/**
 * The `sqlite:` URL that names the file `path`, with `query` as its options where it has any: the
 * inverse of `sqlitePath`, so the `%`, `?` and `#` that reading would take for an escape, the query
 * and the fragment are escaped (`sqlite_url` in engine/core/src/url.rs).
 */
export function sqliteUrl(path: string, query: string): string {
  const escaped = path.replaceAll("%", "%25").replaceAll("?", "%3F").replaceAll("#", "%23");
  return query ? `sqlite:${escaped}?${query}` : `sqlite:${escaped}`;
}

/** The options a URL carries after its `?`, without its fragment: what `sqliteUrl` takes again. */
export function urlQuery(url: string): string {
  return queryOf(url)[1];
}

/** A URL without its fragment, split at its query: what comes before the `?`, and what after it. */
function queryOf(url: string): [string, string] {
  const bare = url.split("#")[0]!;
  const at = bare.indexOf("?");
  return at < 0 ? [bare, ""] : [bare.slice(0, at), bare.slice(at + 1)];
}

/** `%XX` escapes decoded, as in a URL's path; a `%` not before two hexadecimal digits is kept, and bytes that are not UTF-8 read as U+FFFD (`percent_decode` in engine/core/src/url.rs). */
function percentDecode(text: string): string {
  return text.replace(/(?:%[0-9a-fA-F]{2})+/g, (run) => new TextDecoder().decode(Uint8Array.from(run.slice(1).split("%"), (h) => parseInt(h, 16))));
}
