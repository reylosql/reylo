// The project file, `.reylo.yaml` (or `.reylo.yml`), and the connection it names. The nearest one at
// or above a directory is its project's, unless a package nearer holds Reylo Migrate's files;
// `REYLO_CONFIG` names another file. It is read by the engine so that every reylo tool reads the
// same YAML the same way, with the variables of the environment: the process environment first,
// then the `.env` files the project file names under `env` (by default `.env.local`, then `.env`,
// beside it), each `${VAR}` substituted in the value YAML reads it in and read as that key's type
// (engine/core/src/config.rs), and a key that needs one nothing sets refused where it is read. A `$(command)` in `direct_url` is
// replaced by what the command prints, so that a secret can come from a password manager or a cloud's token command instead of
// a file. The URL's scheme names the dialect. The connection is the shadow database of
// `reylo migrate deploy --dry-run -- <command>` inside that command, else
// `direct_url`, else `${DATABASE_URL}`, and never `url`, which the file keeps for another use
// (wiki/project-config.md section 4). A file that sets `url` without `direct_url` is told so by
// `reylo analyze` and `reylo play`, once, and by the error a project with no connection gets; never by an error of
// its own, since TypeScript makes every content mapper diagnostic one. With no URL, the dialect
// is the one the entries of the project's cache (`reylo/.cache/`) record.
import { spawnSync, type SpawnSyncOptionsWithStringEncoding } from "node:child_process";
import { existsSync, readdirSync, readFileSync, realpathSync } from "node:fs";
import { createRequire } from "node:module";
import { basename, dirname, isAbsolute, join, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { type Engine, MissingEngine } from "./engine.ts";
import type { Response } from "./engine-core.ts";
import { nativeBinary } from "./native.ts";
import { canonical } from "./file-stamp.ts";
import { DECIMAL_LIBRARIES, type Codecs, type DecimalLibrary, type Library } from "./codecs.ts";
import { observe, type BuildInputs } from "./build-inputs.ts";

export type Dialect = "postgres" | "sqlite" | "mysql" | "clickhouse" | "sqlserver";

/** What the engine reads out of `.reylo.yaml`: the keys the library looks at. */
export type ProjectFile = {
  /** Never the type check's connection: read only to say so. */
  url?: string;
  direct_url?: string;
  env?: string[];
  allow_untyped_params?: boolean;
  allow_nested_arrays?: boolean;
  sqlcommenter?: boolean;
  /** The directory of the project's own files, `reylo` beside the project file when absent. */
  dir?: string;
  js?: { codecs?: Codecs; brand_ids?: boolean };
  /** Reylo Migrate's settings, which its own code reads. */
  migrate?: { exclude?: unknown; schema?: string; strict_checks?: boolean };
  /** Third-party code generators run by `reylo generate`. */
  generators?: Record<string, string[]>;
  /** Each key whose value names a variable nothing sets, with no fallback, and those variables, by name: the value keeps it as written, and is refused where it is read. */
  unset?: Record<string, string[]>;
};

export type ResolvedProject = {
  /** The project file, when there is one. */
  file: string | undefined;
  /** The directory a relative path in the project resolves against: the package's. */
  root: string;
  /** The package the project was resolved for, whose `package.json` names the app's SQLite drivers and engines: the nearest one at or above its directory, which a workspace package that takes its repository's project keeps; else `root`. */
  package: string;
  /** The cache the type check and the build steps share: `.cache/` in the project's `reylo/` directory. */
  cache: string;
  /** Never fall back to analyses that couldn't be checked against a live database. */
  requireLive: boolean;
  /** Whether every type is read from `reylo/.cache/` and the database never asked: `REYLO_OFFLINE` is on, whose reading leaves `url` undefined. */
  offline: boolean;
  dialect: Dialect;
  /** Whether a parameter the statement does not type is an error rather than `unknown`: true unless the file says `allow_untyped_params: true`. */
  strictParams: boolean;
  /** Whether a Postgres array column may hold nested arrays, typed at any depth and with nothing refused, as a parameter of its type takes them: false unless the file says `allow_nested_arrays: true`. */
  allowNestedArrays: boolean;
  /** Whether TypeScript distinguishes IDs by their primary key. */
  brandIds: boolean;
  /** Whether each statement carries a sqlcommenter comment naming its file (src/sqlcommenter.ts): true unless the file says `sqlcommenter: false`. */
  sqlcommenter: boolean;
  /** The type `.run()` gives each family of values where the file's `js.codecs` names one (src/codecs.ts). */
  codecs: Codecs;
  /** The connection the type check uses: a dry run's shadow inside its command, else `direct_url` when the file names one, else `DATABASE_URL`; never `url`. */
  url: string | undefined;
  /** Where the URL came from, for a diagnostic: never the URL itself. */
  urlSource: string;
  /**
   * Where `direct_url` runs a `$(command)`: runs each command again, past the output this process
   * keeps, and returns the URL they make now, or undefined when one fails. The session calls it
   * when the database refuses the login, as when a short-lived token has expired. Set too when a
   * command failed, whose failure is then `error`.
   */
  refreshUrl: (() => string | undefined) | undefined;
  /** The files a change to which changes the project: the project file and the `.env` files. Which directory is the project is `projectMarkers`'. */
  watched: string[];
  /** Why the project cannot be used, already placed (`.reylo.yaml:3:1: ...`); every transform reports it. */
  error: string | undefined;
  /** Why the project file couldn't be read, which leaves every setting at its default, the directory included. */
  unread?: string | undefined;
  /** The project file's `migrate.exclude`, as the engine read it, for Reylo Migrate's own code, which refuses it first where `need` does. */
  exclude?: unknown;
  /** Why a key its caller reads can't be read: its value names a variable nothing sets, with no fallback. The type check's own keys are refused in `error`; a caller that reads another asks here first (`migrate.exclude`, and `dir` for the migrations). */
  need: (key: string) => string | undefined;
  /** The project file's `migrate.schema` as written, which declares the schema in place of `schema.sql`. */
  schemaDeclared: string | undefined;
  /** That the file sets `url`, which Reylo does not read, and no `direct_url`: said once per project, never an error. */
  notice: string | undefined;
  /** What a statement with no analysis is told when the project has no connection: where to set one, or that the build is offline. */
  missingUrl: string;
};

export const PROJECT_FILE = ".reylo.yaml";
/** The names the project file may take; the first is the one messages name. */
export const PROJECT_FILES = [PROJECT_FILE, ".reylo.yml"] as const;
const DEFAULT_ENV_FILES = [".env.local", ".env"];

/** The files that make a directory a project's root: a JavaScript package's, a Rust crate's, a Go module's or a Blood package's. The engine (`MANIFESTS` in engine/native/src/project.rs) and the Go module's search (`manifests` in go/internal/gen/project.go) keep the same list, and all three are held to engine/native/src/project-cases.json. */
export const MANIFESTS = ["package.json", "Cargo.toml", "go.mod", "package.blood"] as const;

/** Whether `dir` holds one of `MANIFESTS`. */
export function isPackage(dir: string): boolean {
  return MANIFESTS.some((name) => existsSync(join(dir, name)));
}

/** `from` and the directories above it, up to the home directory (`HOME`, or `USERPROFILE` on Windows, in `env`) and not including it. A home directory is no project's, though a stray `package.json` can sit there, and taking it would make every directory below it one project (engine/native/src/project.rs). */
function* ancestors(from: string, env: Record<string, string | undefined>): Generator<string> {
  const home = process.platform === "win32" ? env.USERPROFILE : env.HOME;
  // As written, or with its links resolved, as a working directory has them.
  const stops = home ? [resolve(home), realOr(home)] : [];
  for (let dir = resolve(from); !stops.includes(dir); dir = dirname(dir)) {
    yield dir;
    if (dirname(dir) === dir) break;
  }
}

/** The nearest directory at or above `from`, below the home directory, that holds one of `MANIFESTS`, so that a crate or a Go module inside a JavaScript repository is a project of its own. */
function manifestDir(from: string, env: Record<string, string | undefined>): string | undefined {
  for (const dir of ancestors(from, env)) if (isPackage(dir)) return dir;
  return undefined;
}

/** The package directory: the nearest one at or above `from`, below the home directory, that holds one of `MANIFESTS`, else `from`. */
export function packageDir(from: string, env: Record<string, string | undefined> = process.env): string {
  return manifestDir(from, env) ?? resolve(from);
}

/** The files that give a directory configuration of its own: a project file, wherever it sits, or beside a manifest what Reylo Migrate keeps in its default Reylo directory. A cache or environment file alone does not. The engine and Go module keep the same list, held to engine/native/src/project-cases.json. */
export const OWN_CONFIG = [...PROJECT_FILES, "reylo/schema.sql", "reylo/migrations", "reylo/reylo.lock"];

/** The files that make `dir` a project's once one is there (`OWN_CONFIG`). */
function ownConfig(dir: string): string[] {
  return (isPackage(dir) ? OWN_CONFIG : PROJECT_FILES).map((name) => join(dir, name));
}

/** The directories a project is looked for in: `from` and those above it, up to the first with configuration of its own, the home directory, or a `node_modules`, since a dependency is no part of the app's project. */
function searched(from: string, env: Record<string, string | undefined>): string[] {
  const dirs: string[] = [];
  for (const dir of ancestors(from, env)) {
    if (basename(dir) === "node_modules") break;
    dirs.push(dir);
    if (ownConfig(dir).some(existsSync)) break;
  }
  return dirs;
}

/** The files that decide which directory is the project of `from`: configuration of its own in each one searched. */
export function projectMarkers(from: string, env: Record<string, string | undefined> = process.env): string[] {
  return env.REYLO_CONFIG ? [] : searched(from, env).flatMap(ownConfig);
}

/** The files that decide a directory's project and package: a manifest in each directory up to both, then `projectMarkers`. */
export function ownershipCandidates(from: string, env: Record<string, string | undefined> = process.env, discovery = false): string[] {
  const above = [...ancestors(from, env)];
  const own = above.findIndex(isPackage);
  const project = env.REYLO_CONFIG ? [] : searched(from, env);
  const manifests = above.slice(0, own < 0 ? above.length : Math.max(own + 1, project.length)).flatMap((dir) => {
    const all = MANIFESTS.map((name) => join(dir, name));
    // Discovery snapshots every candidate, including an absent one that can
    // appear during resolution. Afterward, one manifest makes the package
    // whichever others appear beside it.
    const present = discovery ? [] : all.filter(existsSync);
    return present.length ? present : all;
  });
  return [...manifests, ...project.flatMap(ownConfig)];
}

/**
 * The directory whose project `from` belongs to: the nearest one at or above it with configuration of
 * its own (`OWN_CONFIG`), so that a folder with a project file has its own database, and a workspace
 * package with none takes its repository's; else the nearest package; undefined outside both. The
 * engine (`project_dir` in engine/native/src/project.rs) and the Go module's search (`projectDir` in
 * go/internal/gen/project.go) find the same one, all three held to
 * engine/native/src/project-cases.json.
 */
function projectDir(from: string, env: Record<string, string | undefined>): string | undefined {
  const last = searched(from, env).at(-1);
  return last !== undefined && ownConfig(last).some(existsSync) ? last : manifestDir(from, env);
}

/** The root of the project of the directory `from`: its project file's directory, else `projectDir`, else `from`, as the engine finds it (`project_root` in engine/native/src/project.rs). */
export function projectRoot(from: string, env: Record<string, string | undefined> = process.env): string {
  return env.REYLO_CONFIG ? dirname(resolve(env.REYLO_CONFIG)) : (projectDir(from, env) ?? resolve(from));
}

/** The project file in `dir`, if any. */
function besideIn(dir: string): string | undefined {
  return PROJECT_FILES.map((name) => join(dir, name)).find((path) => existsSync(path));
}

function realOr(path: string): string {
  try {
    return realpathSync(path);
  } catch {
    return resolve(path);
  }
}

/**
 * A `.sql` file's path from the root of its own project (`projectRoot`), written with `/`: the
 * query's `source`, and the file its sqlcommenter comment names.
 */
export function sourceName(path: string, root: string): string {
  return relative(root, path).split(sep).join("/");
}

/** The project file for a directory: `REYLO_CONFIG`, or `.reylo.yaml` (else `.reylo.yml`) in its project's directory (`projectDir`), as the engine finds it (`find` in engine/native/src/project.rs). */
export function findProjectFile(from: string, env: Record<string, string | undefined> = process.env): string | undefined {
  if (env.REYLO_CONFIG) return resolve(env.REYLO_CONFIG);
  const dir = projectDir(from, env);
  return dir === undefined ? undefined : besideIn(dir);
}

/** A database's refusal, with where its URL came from when that isn't the file's own package: a project file in a folder or above the package may name another database than the reader has in mind. One read from the cache unchecked (`unverified`) names none, since any database's may answer. */
export function refusalOf(project: ResolvedProject, unverified: string | undefined, message: string): string {
  return unverified || project.root === project.package ? message : `${message} (database from ${project.urlSource})`;
}

/** How many of the cache's entries are read for the dialect where no URL names one. */
const CACHED_READ = 32;

/**
 * The dialects the entries in the project's cache record (src/analyze.ts), which name the
 * database where no URL does: a build with no URL reads them. A few entries are read, which a
 * project's are all of one dialect unless its database changed. With `named`, the dialect of a URL
 * left unread, that one alone where any entry is of it.
 */
function cachedDialects(cache: string, named?: Dialect): Dialect[] {
  const dir = join(cache, "queries");
  let names: string[];
  try {
    names = readdirSync(dir).filter((n) => n.endsWith(".json"));
  } catch {
    return [];
  }
  const found = new Set<Dialect>();
  for (const name of named ? names : names.slice(0, CACHED_READ)) {
    try {
      const { dialect } = JSON.parse(readFileSync(join(dir, name), "utf8")) as { dialect?: unknown };
      if (named && dialect === named) return [named];
      if (dialect === "postgres" || dialect === "mysql" || dialect === "sqlite" || dialect === "clickhouse" || dialect === "sqlserver") found.add(dialect);
    } catch {}
    if (!named && found.size > 1) break;
  }
  return [...found];
}

/**
 * The dialect a connection setting names: its URL's scheme's, or SQL Server's for an ADO.NET
 * connection string, which has no scheme and opens with a keyword of letters, spaces and `_` before
 * a `=`, and is no libpq line of `key=value` settings parted by spaces with no `;`
 * (`Dialect::of_url` in engine/core/src/dialect.rs; both are held to
 * engine/native/src/url-dialect-cases.json). Undefined for a scheme reylo does not read.
 */
export function dialectOf(url: string): Dialect | undefined {
  const scheme = /^([a-z][a-z0-9+.-]*):/i.exec(url)?.[1]?.toLowerCase();
  if (scheme === undefined) return /^[\s;]*[a-z][a-z _]*=/i.test(url) && (url.includes(";") || !/^\s*\w+=\S*\s+\w+=/.test(url)) ? "sqlserver" : undefined;
  if (scheme === "postgres" || scheme === "postgresql") return "postgres";
  if (scheme === "mysql" || scheme === "mariadb") return "mysql";
  if (scheme === "file" || scheme === "sqlite") return "sqlite";
  if (scheme === "sqlserver" || scheme === "mssql") return "sqlserver";
  // ClickHouse is named by the URL of its HTTP interface, as an app gives it to @clickhouse/client,
  // after `clickhouse+`: a bare http:// or https:// names no one database.
  if (scheme === "clickhouse+http" || scheme === "clickhouse+https") return "clickhouse";
  return undefined;
}

/**
 * An env file's variables, none when it is missing or cannot be read, read as dotenv reads them, so
 * that Reylo reads the value the app does. A line ends at `\n`, `\r\n` or `\r`, and is `NAME=value`,
 * `export ` before it or not; a line whose first character is `#`, or that has no `=`, sets nothing.
 * A value in double, single or back quotes is what lies between them, lines included, when nothing
 * but blanks and a comment follows the closing quote on its line; any other value is its line up to
 * the first `#`, spaces and tabs trimmed, less a quote at each end. In a value that starts with a
 * double quote, `\n` and `\r` are a newline and a carriage return. Node's own `parseEnv` is not used:
 * a line whose empty value ends in a space takes the next line as its value there. The binary reads
 * env files the same way (`parse_env` in engine/native/src/project.rs), and both are held to
 * engine/native/src/env-file-cases.json.
 */
export function readEnvFile(path: string): Record<string, string> {
  let text: string;
  try {
    text = readFileSync(path, "utf8").replace(/^\uFEFF/, "").replace(/\r\n?/g, "\n");
  } catch {
    return {};
  }
  const lineEnd = (from: number) => {
    const n = text.indexOf("\n", from);
    return n < 0 ? text.length : n;
  };
  const vars: Record<string, string> = Object.create(null);
  for (let at = 0; at < text.length; ) {
    let end = lineEnd(at);
    const line = text.slice(at, end);
    const eq = /^[ \t]*#/.test(line) ? -1 : line.indexOf("=");
    if (eq < 0) {
      at = end + 1;
      continue;
    }
    const name = /^[ \t]*(?:export[ \t]+)?([A-Za-z_][A-Za-z0-9_]*)[ \t]*$/.exec(line.slice(0, eq))?.[1];
    const start = at + eq + 1 + /^[ \t]*/.exec(line.slice(eq + 1))![0].length;
    let raw = text.slice(start, end).split("#")[0]!.replace(/[ \t]+$/, "");
    const quote = text[start];
    if (quote === '"' || quote === "'" || quote === "`") {
      // The quote closes, as in dotenv, at the first quote of its kind that no backslash escapes, or
      // else at an escaped one before it, the last first: at the first of these that nothing but
      // blanks and a comment follows on its line.
      const escaped: number[] = [];
      let close = text.indexOf(quote, start + 1);
      for (; close >= 0 && text[close - 1] === "\\"; close = text.indexOf(quote, close + 1)) escaped.push(close);
      const closes = [...(close >= 0 ? [close] : []), ...escaped.reverse()].find((p) => /^[ \t]*(?:#.*)?$/.test(text.slice(p + 1, lineEnd(p))));
      if (closes !== undefined) {
        raw = text.slice(start, closes + 1);
        end = lineEnd(closes);
      }
    }
    let value = raw.length > 1 && /^["'`]/.test(raw) && raw.endsWith(raw[0]!) ? raw.slice(1, -1) : raw;
    if (raw.startsWith('"')) value = value.replaceAll("\\n", "\n").replaceAll("\\r", "\r");
    if (name) vars[name] = value;
    at = end + 1;
  }
  return vars;
}

/** 1-based line and column of a byte offset, for a message that names the place in the file: the column in characters, as `reylo analyze` counts it. */
function place(text: string, offset: number): string {
  const before = Buffer.from(text, "utf8").subarray(0, offset).toString("utf8");
  const lines = before.split("\n");
  return `${lines.length}:${[...lines.at(-1)!].length + 1}`;
}

/** Why a file could not be read, as `reylo analyze` says it (`unreadable` in engine/native/src/project.rs). */
function unreadable(e: NodeJS.ErrnoException): string {
  if (e.code === "ENOENT") return "it does not exist";
  if (e.code === "EISDIR") return "it is a directory";
  if (e.code === "EACCES" || e.code === "EPERM") return "permission to read it is denied";
  return e.message;
}

/**
 * Where the project file sets `types`, which was removed on 2026-10-20: Reylo gives every value
 * its type itself, one representation per SQL type on every driver (src/values.ts), so nothing
 * is left to set. The engine still reads the key, so the loader refuses it first.
 */
const TYPES_KEY = /^types[ \t]*:/m;

/** How long a `$(command)` in `direct_url` may run: long enough to answer a password manager's prompt. */
const COMMAND_TIMEOUT_MS = 120_000;
/** How long a command's failure stands before the command is run again. */
const FAILED_COMMAND_TTL = 60_000;
/** The variable a command of the project file runs with, which names that command and each it runs inside, a line each: its key, a space and its project file (`RUNNING` in engine/native/src/project.rs). */
const RUNNING = "REYLO_RUNNING_COMMANDS";
/** How many runs of a command may be inside one another. Its script may run Reylo on the project once more, whose own run of the script finds the database made and ends; a third would be one of a script that never does. */
const NESTED_RUNS = 2;
/** How many commands may be inside one another, whatever their projects: a script that copies its project, or several projects that use one another, never repeat one often enough to be told by it. */
const NESTED_COMMANDS = 4;
/** Why a command isn't run inside `NESTED_COMMANDS` others, after its name in a message (`TOO_DEEP` in engine/native/src/project.rs). */
const TOO_DEEP = "which would run inside four other commands that each use Reylo, the most it allows. Nest fewer of them";
/** What `startsItself`'s reason holds (`ENDLESS` in engine/native/src/project.rs). */
const ENDLESS = "and so starts itself again without end";

/** Why `direct_url`'s command in the project file `file` isn't run again inside itself, after its name in a message (`starts_itself` in engine/native/src/project.rs). It is read from a run further out, whose directory may be another, so it names the file whole. */
function startsItself(file: string): string {
  return `which uses Reylo on its own project, ${file}, ${ENDLESS}. Inside it, pass --url to each reylo command, and run or build no query from a .sql file`;
}

/** A project file in its directory as the system spells it, which names the project however it was reached (`real_file` in engine/native/src/project.rs). A project file that is a link is its own directory's, not the file's it leads to. */
function realFile(file: string): string {
  return join(canonical(dirname(file)), basename(file));
}

/** The commands of project files this process runs inside, the outermost first, as `RUNNING` names them. */
function running(env: Record<string, string | undefined>): string[] {
  return env[RUNNING]?.split("\n") ?? [];
}

/** Whether this process runs inside a `$(command)` of the project file of the directory `from`, before the database or the schema it prints is there. */
export function insideCommand(from: string, env: Record<string, string | undefined> = process.env): boolean {
  const commands = running(env);
  const file = commands.length ? findProjectFile(from, env) : undefined;
  return file !== undefined && ["direct_url", "migrate.schema"].some((key) => commands.includes(`${key} ${realFile(file)}`));
}

/** A part of `direct_url`: text as written, or a `$(command)` whose output takes its place. */
type UrlPart = { text: string } | { command: string };

/** A text with each variable replaced by its value: the text, each variable whose value it took, in order, and each it needs that nothing sets. */
export type Interpolated = { value: string; read: string[]; unset: string[] };

/**
 * `text` with each `${VAR}` replaced by its value, which `get` gives where something sets it, and
 * each `${VAR:-fallback}` by its variable's, or where that is unset or empty by its fallback, read
 * the same way, as a shell reads one; a variable that needs one nothing sets is kept as written. A
 * name is a letter or `_`, then letters, digits and `_`, a fallback may span lines, and a `${`
 * that opens neither stays as written. A value is never read for variables again. The engine reads
 * a value the same way (`substitute` in engine/core/src/substitute.rs), and both are held to
 * engine/core/src/variable-cases.json.
 */
export function interpolate(text: string, get: (name: string) => string | undefined): Interpolated {
  const out: Interpolated = { value: "", read: [], unset: [] };
  let rest = text;
  for (;;) {
    const at = rest.indexOf("${");
    if (at < 0) {
      out.value += rest;
      return out;
    }
    out.value += rest.slice(0, at);
    const after = rest.slice(at + 2);
    const opened = /^([A-Za-z_][A-Za-z0-9_]*)(\}|:-)/.exec(after);
    // Where a fallback's own `}` falls, past any `${…}` inside it; -1 where it never closes.
    let end = -1;
    if (opened?.[2] === ":-") {
      for (let depth = 1, i = opened[0].length; i < after.length; i++) {
        if (after.startsWith("${", i)) {
          depth++;
          i++;
        } else if (after[i] === "}" && --depth === 0) {
          end = i;
          break;
        }
      }
    }
    if (!opened || (opened[2] === ":-" && end < 0)) {
      out.value += "${";
      rest = after;
      continue;
    }
    const name = opened[1]!;
    const value = get(name);
    const close = opened[2] === "}" ? opened[0].length : end + 1;
    const fallback = opened[2] === "}" ? undefined : after.slice(opened[0].length, end);
    rest = after.slice(close);
    if (fallback === undefined ? value !== undefined : value) {
      out.read.push(name);
      out.value += value;
      continue;
    }
    const read = fallback === undefined ? { value: "", read: [], unset: [name] } : interpolate(fallback, get);
    if (read.unset.length) {
      out.unset.push(...read.unset);
      out.value += `\${${after.slice(0, close)}`;
    } else {
      out.read.push(...read.read);
      out.value += read.value;
    }
  }
}

/** The message for a key of the project file `file` that names variables nothing sets, which names the env files read, then `hint` (`envHint`): none for `env`, which reads the environment alone (`unset_message` in engine/native/src/project.rs). */
function unsetMessage(file: string, key: string, names: string[], envFiles: string[], hint: string): string {
  const named = names.map((n) => `\${${n}}`).join(", ");
  if (key === "env") return `${file}: "env" names ${named}, which the environment does not set.`;
  return `${file}: "${key}" names ${named}, which neither the environment nor ${envFiles.join(" nor ")} sets.${hint}`;
}

/** Where the project's directory is below its package, and an env file of the package's sets one of `names` but isn't read, the `env` that reads it too (`env_hint` in engine/native/src/project.rs). */
function envHint(root: string, own: string | undefined, file: string | undefined, envFiles: string[], names: string[], shown: (path: string) => string): string {
  if (own === undefined || !root.startsWith(own + sep)) return "";
  const unread = DEFAULT_ENV_FILES.map((name) => join(own, name)).find((path) => !envFiles.includes(path) && names.some((name) => readEnvFile(path)[name] !== undefined));
  if (unread === undefined) return "";
  const env = [...envFiles.filter((path) => existsSync(path)), unread].map((path) => relative(root, path).split(sep).join("/"));
  return ` To read ${shown(unread)}, set env: [${env.join(", ")}] in ${shown(file ?? join(root, PROJECT_FILE))}.`;
}

/** The variables the env files set, each read by `read`, the first file to set one winning. */
function fileVariables(files: string[], read: (path: string) => Record<string, string>): Record<string, string> {
  const variables: Record<string, string> = {};
  for (const path of [...files].reverse()) Object.assign(variables, read(path));
  return variables;
}

/**
 * `direct_url` cut into its text and its `$(command)`s. A command ends at the `)` that balances
 * its `$(`, outside quotes, as in a shell. A `$(` left open is the offset it opens at.
 */
export function urlParts(written: string): UrlPart[] | { open: number } {
  const parts: UrlPart[] = [];
  let text = "";
  for (let i = 0; i < written.length; ) {
    if (written[i] !== "$" || written[i + 1] !== "(") {
      text += written[i++];
      continue;
    }
    let depth = 1;
    let quote: string | undefined;
    let j = i + 2;
    for (; j < written.length && depth > 0; j++) {
      const c = written[j];
      if (quote) {
        if (c === quote) quote = undefined;
        else if (c === "\\" && quote === '"') j++;
      } else if (c === "'" || c === '"') quote = c;
      else if (c === "\\") j++;
      else if (c === "(") depth++;
      else if (c === ")") depth--;
    }
    if (depth > 0) return { open: i };
    if (text) parts.push({ text });
    text = "";
    parts.push({ command: written.slice(i + 2, j - 1) });
    i = j;
  }
  if (text) parts.push({ text });
  return parts;
}

/**
 * The commands whose output lands in the URL's user or password: between `://` and the `@` that
 * ends them. Their output is percent-encoded there, as a password with `/`, `@` or `?` in it, such
 * as a cloud's database token, would otherwise end the user part early; the drivers decode it. A
 * command elsewhere, such as one that prints the whole URL, is taken as printed.
 */
function inUserinfo(parts: UrlPart[]): Set<UrlPart> {
  let skeleton = "";
  const placed = new Map<number, UrlPart>();
  for (const part of parts) {
    if ("text" in part) skeleton += part.text;
    else {
      placed.set(skeleton.length, part);
      skeleton += "\0";
    }
  }
  const inside = new Set<UrlPart>();
  const scheme = skeleton.indexOf("://");
  if (scheme < 0) return inside;
  const start = scheme + 3;
  const ends = ["/", "?", "#"].map((d) => skeleton.indexOf(d, start)).filter((k) => k >= 0);
  const authorityEnd = Math.min(skeleton.length, ...ends);
  const userinfoEnd = skeleton.lastIndexOf("@", authorityEnd - 1);
  for (const [at, part] of placed) if (at >= start && at < userinfoEnd) inside.add(part);
  return inside;
}

/**
 * The commands that are the whole of a value of an ADO.NET connection string, between its `=` and
 * the `;` after it: their output is written as a value there (`connectionStringValue`), as a password
 * with a `;` in it would otherwise end the value early (`whole_values` in engine/native/src/project.rs).
 */
function wholeValues(parts: UrlPart[]): Set<UrlPart> {
  let skeleton = "";
  const placed = new Map<number, UrlPart>();
  for (const part of parts) {
    if ("text" in part) skeleton += part.text;
    else {
      placed.set(skeleton.length, part);
      skeleton += "\0";
    }
  }
  const values = new Set<UrlPart>();
  if (dialectOf(skeleton) !== "sqlserver" || /^[a-z][a-z0-9+.-]*:/i.test(skeleton)) return values;
  for (const [at, part] of placed) if (skeleton.slice(0, at).trimEnd().endsWith("=") && /^\s*(;|$)/.test(skeleton.slice(at + 1))) values.add(part);
  return values;
}

/**
 * A value as a connection string holds it: as it is, or in double quotes where it holds a `;`, a
 * quote or space at either end, with a `"` in it doubled, or in single quotes where it holds a `"`
 * and no `'` (`quoted` in engine/core/src/url/sqlserver.rs).
 */
export function connectionStringValue(value: string): string {
  // A value that opens with `=` reads as the keyword's own `==` unless it is quoted.
  if (value !== "" && !/[;"']/.test(value) && value.trim() === value && !value.startsWith("=")) return value;
  if (value.includes('"') && !value.includes("'")) return `'${value}'`;
  return `"${value.replaceAll('"', '""')}"`;
}

/** What each command printed, by directory, command and the environment it ran in: run once per process, and again on a refused login or after a failure has stood a minute. */
const commandOutputs = new Map<string, { value: string } | { error: string; at: number }>();

/** The engine binary, whose `reylo shell -c` runs a command on Windows, or why there is none. */
function windowsShell(): { binary: string } | { error: string } {
  try {
    return { binary: nativeBinary() };
  } catch (e) {
    return { error: (e as Error).message };
  }
}

/** A line that opens with an error's name, a program's before it or not: `TypeError [ERR_X]: …`, `ENOENT: …`, `psql:a.sql:1: ERROR: …`. */
const ERROR_LINE = /^(?:\S+: )?(?:[\w.$]*(?:[Ee]rror|Exception)|E[A-Z]+)(?: \[\w+\])?: (.*)/;

/**
 * Why a command failed, off its stderr: the first line that names an error, since a crash in Node,
 * Bun or Python opens with where it happened, else the first line. One that says only that a
 * command of its own failed gives way to what that command printed: the line after it where the
 * script read that command's stderr, else the first. At most 300 characters, as a command can print
 * a password. `command_error` in engine/native/src/project.rs reads the same.
 */
function commandError(stderr: string): string | undefined {
  const lines = stderr.split(/\r?\n/).filter((line) => line.trim());
  const errors = lines.flatMap((line, i) => {
    const said = ERROR_LINE.exec(line)?.[1];
    return said === undefined ? [] : [{ line, after: lines[i + 1] ?? "", command: /^Command | exit /.test(said) }];
  });
  const why = errors.find((e) => !e.command)?.line ?? (errors[0] && /^\S/.test(errors[0].after) ? errors[0].after : lines[0]);
  const said = why?.trim().slice(0, 300).replace(/\.$/, "");
  return said?.includes('Unknown file extension ".sql"') ? `${said}. Add --import reylo/register to the command` : said;
}

/** What a command in `direct_url` of the project file `file` prints, its trailing newlines dropped, or why it printed nothing usable. */
function commandOutput(command: string, file: string, cwd: string, env: Record<string, string>, fresh: boolean): { value: string } | { error: string } {
  const key = `${cwd}\0${command}\0${JSON.stringify(Object.entries(env).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)))}`;
  const kept = commandOutputs.get(key);
  if (!fresh && kept && ("value" in kept || Date.now() - kept.at < FAILED_COMMAND_TTL)) return kept;
  const above = running(env);
  const own = `direct_url ${realFile(file)}`;
  const itself = startsItself(realFile(file));
  if (above.filter((c) => c === own).length >= NESTED_RUNS) return { error: itself };
  if (above.length >= NESTED_COMMANDS) return { error: TOO_DEEP };
  // On Windows, which has no sh, in Reylo's own shell, which reads it as `sh -c` does elsewhere,
  // as the engine runs every other `$(…)` of the file (engine/native/src/shell.rs).
  const shell = process.platform === "win32" ? windowsShell() : undefined;
  if (shell && "error" in shell) return { error: `which could not start: ${shell.error}` };
  const options: SpawnSyncOptionsWithStringEncoding = { cwd, env: { ...env, [RUNNING]: [...above, own].join("\n") }, encoding: "utf8", timeout: COMMAND_TIMEOUT_MS, stdio: ["ignore", "pipe", "pipe"], windowsHide: true };
  const run = shell ? spawnSync(shell.binary, ["shell", "-c", command], options) : spawnSync(command, { ...options, shell: true });
  // Another command's refusal, from a run inside this one, is given whole, for the run outside to know its own by.
  const lines = run.stderr?.split(/\r?\n/).map((line) => line.trim()) ?? [];
  const said = lines.find((line) => line.includes(ENDLESS) || line.includes(TOO_DEEP))?.replace(/\.$/, "") ?? commandError(run.stderr ?? "");
  let outcome: { value: string } | { error: string };
  if (run.error) {
    const timedOut = (run.error as NodeJS.ErrnoException).code === "ETIMEDOUT";
    outcome = { error: timedOut ? `which did not finish within ${COMMAND_TIMEOUT_MS / 1000} s` : `which could not start: ${run.error.message}` };
  } else if (run.status !== 0 && run.stderr.includes(itself)) {
    // This command's own refusal, from a run inside it, stands for what each run between says of it.
    outcome = { error: itself };
  } else if (run.status !== 0) {
    outcome = { error: `which ${run.status === null ? `ended on ${run.signal}` : `exited with code ${run.status}`}${said ? `: ${said}` : ""}` };
  } else {
    const value = run.stdout.replace(/[\r\n]+$/, "");
    outcome = value ? { value } : { error: "which printed nothing" };
  }
  commandOutputs.set(key, "value" in outcome ? outcome : { ...outcome, at: Date.now() });
  return outcome;
}

/** The variable `reylo migrate deploy --dry-run -- <command>` names its shadow database in, for the command's analyses alone. */
export const ANALYSIS_URL = "REYLO_ANALYSIS_URL";

/**
 * Whether `REYLO_OFFLINE` has a build read `reylo/.cache/` alone and never the database: 1, or true in
 * any case, as a Rust build reads it (`offline` in engine/native/src/project.rs). Only the process
 * environment sets it, never a `.env` file.
 */
function offlineSwitch(env: Record<string, string | undefined>): boolean {
  return env.REYLO_OFFLINE === "1" || env.REYLO_OFFLINE?.toLowerCase() === "true";
}

/**
 * The project the directory `from` belongs to. `engine` reads the project file: any database's engine does
 * (src/engine.ts, `anyEngine`), and where reylo has none to run a project file is the project's error.
 * With `urlGiven`, a caller has named its own database, so the project's connection is left unread,
 * and neither a command in `direct_url` nor a variable it names can fail; with `url`, that database
 * is the project's, its source named in messages as `url.source` names it. With `live`, the caller
 * reads the database alone and no cache, so `REYLO_OFFLINE` says nothing to it. The project is looked for
 * from `from`, the directory of the `.sql` file it is for (default `base`), and messages name its
 * files from `base`, which a caller gives as the file's package.
 */
export function resolveProject(engine: Pick<Engine, "call"> | MissingEngine, base: string, env: Record<string, string | undefined> = process.env, options: { urlGiven?: boolean; url?: { value: string; source: string }; live?: boolean; from?: string; inputs?: BuildInputs } = {}): ResolvedProject {
  const given = options.urlGiven || options.url !== undefined;
  const from = options.from ?? base;
  const file = findProjectFile(from, env);
  const root = projectRoot(from, env);
  const own = manifestDir(from, env);
  const shown = (path: string) => (isAbsolute(path) ? relative(base, path).split(sep).join("/") || path : path);
  let config: ProjectFile = {};
  let error: string | undefined;
  let text: string | undefined;
  let envFiles = DEFAULT_ENV_FILES.map((f) => resolve(root, f));
  // Each env file is read once, so that every value taken from it, and where it came from, agree.
  const envFileValues = new Map<string, Record<string, string>>();
  const envFile = (path: string): Record<string, string> => {
    let values = envFileValues.get(path);
    if (!values) {
      // Stamped before it is read, so that a change after the read shows.
      observe(options.inputs, path);
      envFileValues.set(path, (values = readEnvFile(path)));
    }
    return values;
  };
  const environment: Record<string, string> = {};
  for (const [name, value] of Object.entries(env)) if (value !== undefined) environment[name] = value;
  if (file) {
    observe(options.inputs, file);
    try {
      text = readFileSync(file, "utf8");
    } catch (e) {
      error = `Cannot read ${shown(file)}: ${unreadable(e as NodeJS.ErrnoException)}.`;
    }
    const types = text === undefined ? null : TYPES_KEY.exec(text);
    if (types) {
      error = `${shown(file!)}:${place(text!, Buffer.byteLength(text!.slice(0, types.index)))}: types: the types section was removed on 2026-10-20. Reylo now gives every value one type on every driver, whatever the driver's settings: a 64-bit integer is a BigInt, a decimal its exact text, a timestamptz its ISO 8601 text in UTC, a date and a timestamp their text, JSON parsed and binary data a Uint8Array. Delete the section.`;
    } else if (text !== undefined) {
      if (engine instanceof MissingEngine) error = `${shown(file)}: ${engine.message}`;
      else {
        const refused = (r: Response, read: string[]) => {
          if (r.status === "configError") return r.error.unset ? unsetMessage(shown(file), r.error.unset.key, r.error.unset.names, read.map(shown), envHint(root, own, file, read, r.error.unset.names, shown)) : `${shown(file)}:${place(text!, r.error.start)}: ${r.error.message}`;
          return `${shown(file)}: ${r.status === "error" ? r.message : `unexpected ${r.status}`}`;
        };
        // The files its variables are read from first, which the `env` key names from the environment alone.
        const listed = engine.call({ op: "envFiles", text, environment }) as Response;
        if (listed.status !== "envFiles") error = refused(listed, []);
        else {
          envFiles = (listed.env ?? DEFAULT_ENV_FILES).map((f) => resolve(root, f));
          const r = engine.call({ op: "config", text, environment, files: fileVariables(envFiles, envFile) }) as Response;
          if (r.status === "config") config = r.config as ProjectFile;
          else error = refused(r, envFiles);
        }
      }
    }
  }
  // Both names in one directory: whichever were read, edits to the other would do nothing.
  const both = PROJECT_FILES.map((name) => join(root, name));
  if (!env.REYLO_CONFIG && both.every((path) => existsSync(path))) error = `${both.map(shown).join(" and ")} are both project files; keep one.`;
  const unread = error;
  // Each env file it names is an input, whether or not a value came from it, since a variable it sets would win over a later file's.
  for (const path of envFiles) observe(options.inputs, path);
  // A key whose value names a variable nothing sets is refused where it is read, and reads as absent.
  const unset = config.unset ?? {};
  const within = (inner: string, outer: string) => inner === outer || inner.startsWith(`${outer}.`);
  const hint = (names: string[]) => envHint(root, own, file, envFiles, names, shown);
  const need = (key: string): string | undefined => {
    const held = Object.keys(unset).find((k) => within(k, key) || within(key, k));
    return held === undefined ? undefined : unsetMessage(shown(file!), held, unset[held]!, envFiles.map(shown), hint(unset[held]!));
  };
  const typeCheckReads = (key: string): boolean => {
    const refused = need(key);
    error ??= refused;
    return refused === undefined;
  };
  // The process environment wins; among the files, the first that sets a variable does.
  const lookup = (name: string): { value: string; source: string } | undefined => {
    if (env[name] !== undefined) return { value: env[name]!, source: `${name} in the environment` };
    for (const path of envFiles) {
      const value = envFile(path)[name];
      if (value !== undefined) return { value, source: `${name} in ${shown(path)}` };
    }
    return undefined;
  };
  let url: string | undefined;
  let urlSource = "DATABASE_URL";
  // Reylo never reads `url`; a file that sets `direct_url` beside it has named Reylo's connection, and is fine.
  const urlAlone = config.url !== undefined && config.direct_url === undefined;
  const notice = urlAlone ? `${shown(file!)}: Reylo does not read url; set direct_url to the dev database Reylo reads your types from (it uses DATABASE_URL meanwhile)` : undefined;
  // The env files it read, and where the project file is or would go, so a .env elsewhere shows why it was not read.
  const read = envFiles.map(shown);
  const files = read.length ? `, ${read.length > 1 ? `${read.slice(0, -1).join(", ")} or ` : ""}${read.at(-1)}` : "";
  const noUrl = urlAlone
    ? `No database URL: ${shown(file!)} sets url, which Reylo does not read; set direct_url there, or DATABASE_URL in the environment${files}.${hint(["DATABASE_URL"])}`
    : `No database URL: set DATABASE_URL in the environment${files}, or "direct_url" in ${shown(file ?? join(root, PROJECT_FILE))}.${hint(["DATABASE_URL"])}`;
  // Inside `reylo migrate deploy --dry-run -- <command>`, every analysis the command runs reads the
  // shadow database it runs on, which it names in REYLO_ANALYSIS_URL. The migrations' own commands
  // never read it, so a deploy inside that command still reaches the project's database.
  const shadow = given ? undefined : env[ANALYSIS_URL] || undefined;
  // Offline the project's own is left unread too, so that no command in it runs.
  const offline = !given && !shadow && !options.live && offlineSwitch(env);
  const written = given || shadow || offline ? undefined : config.direct_url;
  let refreshUrl: (() => string | undefined) | undefined;
  if (written !== undefined) {
    const missing: string[] = [];
    const sources: string[] = [];
    const parts = urlParts(written);
    urlSource = `"direct_url" in ${shown(file!)}`;
    if ("open" in parts) {
      error ??= `${shown(file!)}: "direct_url" opens $( at column ${[...written.slice(0, parts.open)].length + 1} and never closes it.`;
    } else {
      // The text's ${VAR}s are Reylo's; a command's are its shell's, so that no value is read as
      // shell syntax, and its shell sees the variables the text would: the environment's, then
      // the `.env` files'.
      const texts = parts.map((part) => {
        if (!("text" in part)) return undefined;
        const read = interpolate(part.text, (name) => lookup(name)?.value);
        missing.push(...read.unset);
        for (const name of read.read) sources.push(lookup(name)!.source);
        return read.value;
      });
      urlSource += sources.length ? `, ${sources.join(", ")}` : "";
      if (missing.length) {
        error ??= unsetMessage(shown(file!), "direct_url", missing, envFiles.map(shown), hint(missing));
      } else if (parts.some((part) => "command" in part)) {
        const shellEnv: Record<string, string> = {};
        for (const path of [...envFiles].reverse()) Object.assign(shellEnv, envFile(path));
        for (const [name, value] of Object.entries(options.inputs ? env : { ...process.env, ...env })) if (value !== undefined) shellEnv[name] = value;
        const encoded = inUserinfo(parts);
        const values = wholeValues(parts);
        const build = (fresh: boolean): { url: string } | { error: string } => {
          let built = "";
          for (const [i, part] of parts.entries()) {
            if ("text" in part) {
              built += texts[i];
              continue;
            }
            const out = commandOutput(part.command, file!, root, shellEnv, fresh);
            if ("error" in out) return { error: `${shown(file!)}: "direct_url" runs \`${part.command}\`, ${out.error}.` };
            built += encoded.has(part) ? encodeURIComponent(out.value) : values.has(part) ? connectionStringValue(out.value) : out.value;
          }
          return { url: built };
        };
        // A project that cannot be used anyway runs nothing, so that it asks for no password.
        if (!error) {
          const first = build(false);
          if ("error" in first) error = first.error;
          else url = first.url;
          refreshUrl = () => {
            const again = build(true);
            return "url" in again ? again.url : undefined;
          };
        }
      } else url = texts.join("");
    }
  } else if (shadow) {
    url = shadow;
    urlSource = "the shadow database of reylo migrate deploy --dry-run";
  } else if (options.url) {
    url = options.url.value;
    urlSource = options.url.source;
  } else if (!given && !offline) {
    const hit = lookup("DATABASE_URL");
    url = hit?.value;
    if (hit) urlSource = hit.source;
  }
  let dialect = url ? dialectOf(url) : "postgres";
  if (url && !dialect) error ??= `Cannot tell the database from the URL (${urlSource}): reylo reads postgres://, postgresql://, mysql://, sqlserver://, file: and sqlite: URLs, SQL Server's ADO.NET connection strings (Server=…;Database=…), and for ClickHouse clickhouse+http:// or clickhouse+https://, the URL of its HTTP interface.`;
  const unusable = url && dialect === "sqlite" ? sqliteUrlProblem(url) : undefined;
  if (unusable) error ??= `Cannot read the SQLite URL ${url} (${urlSource}): ${unusable}.`;
  // A SQL Server connection, in either spelling, is read by the engine's one reader of it
  // (engine/core/src/url/sqlserver.rs), which refuses one it can't connect with by what it can't honor.
  if (url && dialect === "sqlserver" && !(engine instanceof MissingEngine)) {
    const read = engine.call({ op: "connection", url });
    if (read.status === "error") error ??= `Cannot read the SQL Server connection (${urlSource}): ${read.message}.`;
  }
  // Either name, created or removed, changes the project; on SQLite so do the package.json and
  // pnpm-workspace.yaml that say which drivers each statement is prepared on too
  // (src/sqlite-drivers.ts).
  const watched = [...new Set([...(file ? [file] : []), ...both]), ...envFiles, ...(dialect === "sqlite" ? ["package.json", "pnpm-workspace.yaml"].map((f) => join(own ?? root, f)) : [])];
  // No URL names the database: the entries of the cache, which a build with no URL reads
  // (src/analyze.ts), do where they are all of one dialect.
  const cache = join(resolve(root, (typeCheckReads("dir") ? config.dir : undefined) ?? "reylo"), ".cache");
  // Offline, the URL left unread names it, where its scheme takes no command to know.
  const named = offline ? dialectOf(interpolate(config.direct_url ?? "${DATABASE_URL}", (name) => lookup(name)?.value).value) : undefined;
  const cached = url ? [] : cachedDialects(cache, named);
  if (cached.length === 1) dialect = cached[0];
  const live = env.REYLO_REQUIRE_LIVE;
  if (live !== undefined && live !== "0" && live !== "1") error ??= "REYLO_REQUIRE_LIVE must be 0 or 1.";
  if (offline && live === "1") error ??= "REYLO_REQUIRE_LIVE=1 conflicts with REYLO_OFFLINE: unset the offline switch to check the database.";
  const missingUrl = offline
    ? `Offline (REYLO_OFFLINE in the environment), and ${relative(root, cache).replaceAll("\\", "/")} has no analysis of this statement: build once where the database can be reached, with offline builds off`
    : noUrl;
  return { file, root, package: own ?? root, cache, requireLive: live === "1", offline, dialect: dialect ?? "postgres", strictParams: !(config.allow_untyped_params ?? false), allowNestedArrays: config.allow_nested_arrays ?? false, brandIds: config.js?.brand_ids ?? true, sqlcommenter: config.sqlcommenter ?? true, codecs: config.js?.codecs ?? {}, url, urlSource, refreshUrl, watched, error, unread, ...(config.migrate?.exclude !== undefined && { exclude: config.migrate.exclude }), schemaDeclared: config.migrate?.schema, notice, missingUrl, need };
}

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

/**
 * The name a SQLite URL's database keeps its entries in `reylo/.cache/` by (`sqlite_name` in
 * engine/core/src/url.rs; both are held to sqlite-name-cases.json): `root`'s real directory, since the
 * type check and a bundler may spell it two ways (through a link, by a Windows short name, in another
 * drive-letter case) and a bundler watches the entry of the name it reads, and the URL's path from
 * there without its `.` segments and repeated separators. A link below the root stays as written, so
 * that a database keeps its name where the link is pointed elsewhere or leads nowhere. An absolute
 * path is as the URL writes it.
 *
 * A `..` is taken in the order the system takes it, so that two files opened never share a name.
 * Where a link is followed first, it stays as written after the real directory. Windows takes it from
 * the path's text first (`textual`), so that one out of a linked root leads beside the link: it is
 * taken from the text here too, and the directory it leads to is the one named by its real path.
 */
export function sqliteName(url: string, root: string, textual = process.platform === "win32"): string {
  const raw = writtenPath(url);
  if (raw === ":memory:" || isAbsolute(raw)) return raw;
  let dir = resolve(root);
  const below: string[] = [];
  for (const part of segments(raw)) {
    if (part !== ".." || !textual) below.push(part);
    else if (below.pop() === undefined) dir = dirname(dir);
  }
  return under(canonical(dir), below);
}

/** The path a SQLite URL writes, decoded, or `:memory:`. */
function writtenPath(url: string): string {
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
function segments(path: string): string[] {
  return path.split(sep === "\\" ? /[\\/]/ : "/").filter((part) => part !== "" && part !== ".");
}

/** `parts` below `dir`, each `..` among them kept, which `join` would take from the text. */
function under(dir: string, parts: string[]): string {
  return parts.reduce((path, part) => `${path.endsWith(sep) ? path : path + sep}${part}`, dir);
}

/**
 * What an analysis opens for a SQLite URL (`sqlite_target` in engine/core/src/url.rs): the file
 * `sqlitePath` names, as a SQLite URI that carries the URL's query, which SQLite reads as its own
 * options (`immutable=1`, `vfs=…`, `cache=…`), where it has one; the path alone otherwise. A `mode`
 * is `ro` whatever it asks, since an analysis only reads.
 */
export function sqliteTarget(url: string, baseDir: string): string {
  const path = sqlitePath(url, baseDir);
  const query = queryOf(url)[1];
  if (!query || path === ":memory:") return path;
  const options = query.split("&").filter(Boolean).map((o) => (o.startsWith("mode=") ? "mode=ro" : o));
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

/**
 * The `package.json` of `name` as a file in `dir` imports it, from the nearest `node_modules` up, or
 * where Yarn's Plug'n'Play runs, which keeps no `node_modules`, as its resolver finds it; undefined
 * where none holds it. Node's own resolver is not asked elsewhere: it also searches `NODE_PATH` and
 * the global folders, which an `import` never reads.
 */
function installed(name: string, dir: string): { types?: unknown; typings?: unknown; exports?: unknown; version?: unknown } | undefined {
  const read = (file: string) => {
    try {
      return JSON.parse(readFileSync(file, "utf8"));
    } catch {
      return {};
    }
  };
  for (let at = resolve(dir); ; at = dirname(at)) {
    const file = join(at, "node_modules", name, "package.json");
    if (existsSync(file)) return read(file);
    if (dirname(at) === at) break;
  }
  if (!process.versions.pnp) return undefined;
  const require = createRequire(join(resolve(dir), "_"));
  try {
    return read(require.resolve(`${name}/package.json`));
  } catch {}
  // A package whose `exports` hides its `package.json`: walk up from its entry point to the manifest that names it.
  try {
    for (let at = dirname(require.resolve(name)); dirname(at) !== at; at = dirname(at)) {
      const file = join(at, "package.json");
      if (existsSync(file) && read(file).name === name) return read(file);
    }
  } catch {}
  return undefined;
}

/**
 * Why a `.sql` file in `dir` cannot use the decimal library `js.codecs.decimal` names, which its
 * module imports from the app's own install: the package is not there, or it ships no types and
 * its DefinitelyTyped package is not there either. Undefined where it can.
 */
export function decimalLibraryProblem(codecs: Codecs, dir: string): string | undefined {
  const library = codecs.decimal;
  if (library === undefined || library === "string" || library === "number") return undefined;
  return libraryProblem(library as DecimalLibrary, dir);
}

/**
 * Why a `.sql` file in `dir` cannot use a library `js.codecs` names, which its module imports from
 * the app's own install: the package is not there, or it ships no types and its DefinitelyTyped
 * package is not there either. Undefined where it can.
 */
export function libraryProblem(library: Library, dir: string): string | undefined {
  const types = library === "ip-address" ? undefined : DECIMAL_LIBRARIES[library].types;
  const family = library === "ip-address" ? "inet" : "decimal";
  const setting = `js.codecs.${family} is ${library} in the project file`;
  const pkg = installed(library, dir);
  if (pkg === undefined) return `${setting}, and no ${library} is installed where this file can import it: install it (npm install ${library}), or ${family === "decimal" ? "set js.codecs.decimal to string" : "leave js.codecs.inet out"}.`;
  const typed = pkg.types !== undefined || pkg.typings !== undefined || JSON.stringify(pkg.exports ?? null).includes('"types"');
  if (!typed && types !== undefined && installed(types, dir) === undefined) return `${setting}, which ships no types of its own: install ${types} beside it (npm install --save-dev ${types}).`;
  return undefined;
}

/**
 * Whether a project may declare a global `Temporal` itself, by the types it has installed where a file
 * in `dir` imports them: temporal-spec's, which temporal-polyfill loads before its 1.0. Beside
 * TypeScript's own they are errors wherever a project checks its libraries.
 */
export const ownTemporal = (dir: string): boolean => installed("temporal-spec", dir) !== undefined || String(installed("temporal-polyfill", dir)?.version ?? "").startsWith("0.");

/** Why a `.sql` file in `dir` whose declaration names a GeoJSON type cannot have it: `js.codecs.geometry` types a geometry with @types/geojson's types, which are not installed beside it. */
export function geojsonTypesProblem(dir: string): string | undefined {
  if (installed("@types/geojson", dir) !== undefined) return undefined;
  return "js.codecs.geometry is GeoJSON in the project file, whose types are @types/geojson's, and @types/geojson is not installed where this file can import it: install it (npm install --save-dev @types/geojson).";
}
