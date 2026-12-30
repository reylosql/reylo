// What Reylo's bundler plugins (src/placeholder.ts) put in place of src/embedded-migrations.ts: the project's
// migrations, which `migrate(ctx.storage)` runs on a Durable Object (src/migrate.ts), and nothing
// else of the project file, whose `direct_url` can hold a password. The migrations are those
// `reylo migrate deploy` runs, in its order: the lock's, or with no lock the files' names,
// `init.sql` first. Each object checks its own history against them before it runs any
// (src/migrate.ts), as a deploy does with no shadow database. The files are held to what a deploy
// holds them to first (`check` in engine/migrate/src/commands.rs): a file in the migrations
// directory that isn't a migration, a migration the lock doesn't list yet, one edited after it was
// locked, lines merged out of their order, and a schema.sql the lock's checksum isn't of give
// `migrate` the deploy's refusal to throw rather than migrations to run.
//
// Every bundle that imports reylo holds the placeholder, whether it calls `migrate` or not, so a
// project with no migrations gets none, and a lock that can't be read gives `migrate` its error to
// throw rather than failing a build that may never call it.
import { createHash } from "node:crypto";
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { readSqlFile } from "./sql-text.ts";
import { dirname, join, relative, sep } from "node:path";
import { anyEngine, MissingEngine, REYLO_VERSION, type Engine } from "./engine.ts";
import { projectFileReader, type DeployFiles } from "./migrate-host.ts";
import { projectMarkers, resolveProject, urlParts } from "./project.ts";
import type { Migration } from "./migrate.ts";
import { canonical, normalized } from "./migration-text.ts";

/** Each part after its length, the first 4 bytes of the SHA-256 in hex, as `digest` writes a lock's checksums (engine/migrate/src/lock.rs). */
function digest(parts: string[]): string {
  const h = createHash("sha256");
  for (const part of parts) {
    const bytes = Buffer.from(part, "utf8");
    const length = Buffer.alloc(8);
    length.writeBigUInt64BE(BigInt(bytes.length));
    h.update(length).update(bytes);
  }
  return h.digest("hex").slice(0, 8);
}

/** A lock entry's checksum, as `lock::checksum` writes it. */
export function lockChecksum(prev: string, name: string, sql: string): string {
  return digest([prev, "\n", name, "\n", canonical(normalized(sql))]);
}

/** The lock's checksum of schema.sql's text after the entry `last`, as `lock::schema_sum` writes it. */
export function schemaChecksum(last: string, sql: string): string {
  return digest(["schema\n", last, "\n", canonical(sql.replace(/\r\n/g, "\n"))]);
}

/**
 * The newest version of the lock's format this reads (`READS` in engine/migrate/src/lock.rs). 0.11.0
 * wrote version 2, which differs from 1 only by a `schemas:` line this passes over.
 */
const LOCK_VERSION = 2;

/** A lock's entry: a migration's name and its checksum. */
type LockEntry = { name: string; sum: string };

/**
 * A lock's text, read as `lock::of_text` reads it (engine/migrate/src/lock.rs), or why it doesn't
 * read: `schema`, the checksum of schema.sql, and `migrations`, each entry an object with its
 * `name` and its `checksum`, in either order, or, as locks were written up to 0.8.2, one string,
 * `<file> <checksum>`. An entry with a key it doesn't know, or with a key twice, is refused, as the
 * command line refuses it; a top-level key it doesn't know is passed over, as there. A lock whose
 * `version` is above the one it reads, which a newer Reylo wrote, is `newer`, and read no further.
 */
export function readLock(text: string): { schema?: string; entries: LockEntry[] } | { error: string } | { newer: number } {
  // A value and whether it was quoted: a quoted one as written, a plain one up to a comment.
  const quoted = (raw: string): { text: string; quoted: boolean } => {
    const v = raw.trim();
    const single = /^'((?:[^']|'')*)'(?:\s+#.*)?$/.exec(v);
    if (single) return { text: single[1]!.replace(/''/g, "'"), quoted: true };
    const double = /^"([^"\\]*)"(?:\s+#.*)?$/.exec(v);
    if (double) return { text: double[1]!, quoted: true };
    return { text: v.replace(/(^|\s+)#.*$/, ""), quoted: false };
  };
  const scalar = (raw: string) => quoted(raw).text;
  // `key: value` pairs, as a block mapping's line or a flow mapping's `{ a: b, c: d }`.
  const pair = (raw: string): [string, string] | undefined => {
    const m = /^([A-Za-z_]+):(?:\s+(.*))?$/.exec(raw.trim());
    return m ? [m[1]!, m[2] ?? ""] : undefined;
  };
  let schema: string | undefined;
  const items: { at: number; first: string; more: [number, string][] }[] = [];
  // The version first: a newer one may write the rest in a way this doesn't read. It is a version
  // only as digits with no leading zero, as `of_text` reads it; none, or YAML's null unquoted, is
  // version 1.
  const versions = [...text.matchAll(/^version:(.*)$/gm)].map((m) => quoted(m[1]!));
  if (versions.length === 1 && (versions[0]!.quoted || !["", "~", "null", "Null", "NULL"].includes(versions[0]!.text))) {
    const v = versions[0]!.text;
    if (!/^[1-9][0-9]{0,8}$/.test(v)) return { error: `\`version: ${v}\` isn't a lock's version` };
    if (Number(v) > LOCK_VERSION) return { newer: Number(v) };
  }
  // Under `migrations`, its entries; under `schema` or `version`, nothing more, since a value this
  // reads is on its key's line; under any other key, whatever it holds, passed over.
  let section: "migrations" | "value" | "other" | undefined;
  const seen = new Set<string>();
  let itemIndent: number | undefined;
  const lines = text.split(/\r?\n/);
  for (const [k, line] of lines.entries()) {
    const at = k + 1;
    if (!line.trim() || line.trim().startsWith("#")) continue;
    // A top-level key, but for an entry of `migrations` written without indentation, as YAML allows.
    if (!/^\s/.test(line) && !(section === "migrations" && line.startsWith("- "))) {
      const top = pair(line);
      if (!top) return { error: `its line ${at} doesn't parse` };
      if (seen.has(top[0])) return { error: `its line ${at} gives \`${top[0]}\` a second time` };
      seen.add(top[0]);
      section = top[0] === "migrations" ? "migrations" : top[0] === "schema" || top[0] === "version" ? "value" : "other";
      if (top[0] === "schema") schema = scalar(top[1]) || undefined;
      if (section === "migrations" && scalar(top[1]) !== "" && scalar(top[1]) !== "[]") return { error: `its line ${at} doesn't parse` };
      continue;
    }
    if (section === "other") continue;
    if (section === "value") return { error: `its line ${at} doesn't parse` };
    if (section !== "migrations") return { error: `its line ${at} doesn't parse` };
    // Every entry at the first one's indentation, and an entry's further lines deeper than it.
    const indent = line.length - line.trimStart().length;
    const item = /^\s*-\s+(.*)$/.exec(line);
    itemIndent ??= item ? indent : undefined;
    if (item && indent === itemIndent) items.push({ at, first: item[1]!, more: [] });
    else if (!item && items.length && indent > itemIndent!) items.at(-1)!.more.push([at, line]);
    else return { error: `its line ${at} doesn't parse` };
  }
  const entries: LockEntry[] = [];
  for (const { at, first, more } of items) {
    const flow = /^\{(.*)\}$/.exec(first.trim());
    const fields = flow ? flow[1]!.split(",").filter((f) => f.trim()).map((f) => [at, f] as [number, string]) : pair(first) ? [[at, first] as [number, string], ...more] : undefined;
    if (!fields) {
      // An entry as written up to 0.8.2: its name and its checksum, split by a space.
      const line = scalar(first);
      const space = line.indexOf(" ");
      // The command line reads the entry from its first line, where it says it doesn't parse.
      if (space < 0 || more.length) return { error: `its line ${at} doesn't parse: "${line}" is a migration's name and its checksum` };
      entries.push({ name: line.slice(0, space).trim(), sum: line.slice(space + 1).trim() });
      continue;
    }
    const entry: Partial<LockEntry> = {};
    for (const [line, field] of fields) {
      const kv = pair(field);
      if (!kv) return { error: `its line ${line} doesn't parse` };
      const key = kv[0] === "name" ? "name" : kv[0] === "checksum" ? "sum" : undefined;
      // An entry's key is placed, as the command line places it, at the entry's first line.
      if (!key) return { error: `its line ${at} has \`${kv[0]}\`, which an entry doesn't have` };
      if (entry[key] !== undefined) return { error: `its line ${at} gives \`${kv[0]}\` a second time` };
      entry[key] = scalar(kv[1]);
    }
    if (!entry.name) return { error: `the entry at its line ${at} has no name` };
    if (!entry.sum) return { error: `the entry at its line ${at} has no checksum` };
    entries.push({ name: entry.name, sum: entry.sum });
  }
  return { ...(schema !== undefined && { schema }), entries };
}

/** A merge's conflict markers, by the rule of `conflicted` in engine/migrate/src/lock.rs: a line of seven or more `<` or `>` alone or before a space, which git and jj lengthen past a line in the file that starts like one. */
const CONFLICT = /^(<{7,}|>{7,})( |\r?$)/m;

/** A migration's file name, as `is_migration` reads it (engine/migrate/src/commands.rs), to which tests/migration-text.test.ts holds both. */
// The engine's `\d` is Unicode's decimal digits, so a name with those is a migration there too.
const MIGRATION = /^(init\.sql|\p{Nd}{14}_[a-z0-9_]+\.sql)$/u;

/** Whether a file of the migrations directory is a migration, by its name. */
export const isMigration = (name: string) => MIGRATION.test(name);

/** The order of two file names by their bytes, as the engine sorts them, where a plain `<` compares UTF-16 and differs past the basic plane. */
const compareNames = (a: string, b: string) => Buffer.compare(Buffer.from(a), Buffer.from(b));

/** What reads the project file: the engine, else, where none is installed, the deploy's own module, which reads it with the same code. */
async function projectEngine(): Promise<Pick<Engine, "call"> | MissingEngine> {
  const engine = await anyEngine();
  if (!(engine instanceof MissingEngine)) return engine;
  return projectFileReader().then((reader) => reader as Pick<Engine, "call">, () => engine);
}

/**
 * The refusal of a `schema.sql` beside a `migrate.schema` that doesn't read it, as every migration
 * command refuses it, since no migration would make its tables: the rule and the words of
 * `unread_schema` in engine/native/src/project.rs. A bundle runs none of the key's commands, as a
 * deploy runs none: it holds no schema to check, and the lock's checksum of it is held by the
 * commands of development and CI.
 */
function declaredBeside({ root, file, schemaDeclared }: { root: string; file: string | undefined; schemaDeclared: string | undefined }, schemaPath: string): string | undefined {
  if (schemaDeclared === undefined || !existsSync(schemaPath)) return undefined;
  const shown = (p: string) => relative(root, p).split(sep).join("/"), schema = shown(schemaPath), settings = file === undefined ? ".reylo.yaml" : shown(file);
  const parts = urlParts(schemaDeclared), end = "[\\s\"'`()<>;|&=]", reads = new RegExp(`(?:^|${end})(?:\\./)*${RegExp.escape(schema)}(?:$|${end})`);
  // A command left open is refused as the setting is read.
  if (!Array.isArray(parts) || parts.some((part) => "command" in part && reads.test(part.command.replaceAll("\\", "/")))) return undefined;
  return `${settings} sets migrate.schema, which doesn't name ${schema}: add that path to its command, delete the file, or take migrate.schema out of ${settings}`;
}

/** A path as one word of a shell command, quoted where a shell would split or read it, as `reylo migrate` writes one (`shell_word` in engine/migrate/src/commands.rs). */
function shellWord(path: string): string {
  if (/^[A-Za-z0-9_.$\/-]*$/.test(path)) return path;
  if (process.platform === "win32") return `"${path.replace(/"/g, '\\"')}"`;
  return `'${path.replace(/'/g, "'\\''")}'`;
}

/** A refusal as `reylo migrate` prints it, uncoloured: its title, then each line under it. */
function refusal(title: string, ...lines: string[]): string {
  return [title, ...lines].join("\n");
}

/** The project's migrations in the order they run, or why they can't be read; undefined for a project with none. */
export async function projectMigrations(root: string, env: Record<string, string | undefined> = process.env): Promise<{ list?: Migration[]; error?: string; watched: string[]; dirs: string[] }> {
  // The deploy runs on a connection its caller gives, so the project's own is never read (as in
  // `projectFiles`): a `direct_url` that runs a command doesn't run it.
  const project = resolveProject(await projectEngine(), root, env, { urlGiven: true });
  // The directory of Reylo's files, which `dir` names: the cache is `.cache/` inside it.
  const dir = dirname(project.cache);
  const shown = relative(project.root, dir) || ".";
  const migrationsDir = join(dir, "migrations");
  const lockPath = join(dir, "reylo.lock");
  // The lock's name before 0.8.0, refused as every migration command refuses it (`old_lock` in
  // engine/migrate/src/commands.rs): read as no lock, it would run the migrations in name order.
  const oldPath = join(dir, "reylo-lock.yaml");
  const schemaPath = join(dir, "schema.sql");
  // The project's own files and its env files, whose variables may name the directory or what the deploy leaves out.
  const watched = [...new Set([...project.watched, ...projectMarkers(root, env), lockPath, oldPath, schemaPath])];
  // The migrations directory, whose added and removed files change what is read as much as an edit does.
  const dirs = [migrationsDir];
  // A project file that couldn't be read may name another directory, whose migrations these aren't,
  // as may a `dir` that names a variable nothing sets.
  const unread = project.unread ?? project.need("dir");
  if (unread !== undefined) return { dirs, error: unread, watched };
  const both = declaredBeside(project, schemaPath);
  if (both !== undefined) return { dirs, error: both, watched };
  if (!existsSync(migrationsDir)) return { dirs, watched };
  // Each refusal reads as `reylo migrate` prints it, which engine/migrate/tests/lock-refusal-cases.json holds both to.
  const was = `${shown}/reylo-lock.yaml`;
  const is = `${shown}/reylo.lock`;
  if (existsSync(oldPath)) {
    const error = existsSync(lockPath)
      ? refusal(`Both ${was} and ${is} exist`, `  Reylo reads ${is}, and ignores ${was}, the lock's name before 0.8.0.`, `  Delete ${was} in git:`, `    git rm ${shellWord(was)}`, `  Delete ${was} in jj:`, `    rm ${shellWord(was)}`)
      : refusal(`The lock still has its old name, ${was}`, "  Reylo ignores it under that name, and without a lock it would run the migrations in name order.", "  Rename it in git:", `    git mv ${shellWord(was)} ${shellWord(is)}`, "  Rename it in jj:", `    mv ${shellWord(was)} ${shellWord(is)}`);
    return { dirs, error, watched };
  }
  // Every other entry but a hidden one is refused, lock or not (`stray_problem`); a `.sql` file's rename is left to `reylo migrate`, which names the time to give it.
  const files = readdirSync(migrationsDir).filter((f) => !f.startsWith("."));
  const strays = files.filter((f) => !MIGRATION.test(f)).sort();
  if (strays.length) {
    const title = strays.length === 1 ? `A file in ${shown}/migrations isn't a migration: ${strays[0]}` : `Files in ${shown}/migrations that aren't migrations: ${strays.join(", ")}`;
    return { dirs, error: refusal(title, `  Migrations in ${shown}/migrations are named init.sql or <YYYYMMDDHHMMSS>_<name>.sql, with <name> in a-z, 0-9 and _.`), watched };
  }
  const migrations = files.sort((a, b) => (a === "init.sql" ? -1 : b === "init.sql" ? 1 : compareNames(a, b)));
  let names: string[];
  if (existsSync(lockPath)) {
    const lock = readFileSync(lockPath, "utf8");
    const dev = "    reylo migrate dev";
    // Two branches that each added a migration leave a merge's conflict markers in the lock.
    if (CONFLICT.test(lock)) {
      const keep = (lead: string, command: string) => [`  Keep main's lines ${lead}:`, `    ${command} ${shellWord(is)}`];
      return { dirs, error: refusal("The lock has a merge conflict", "  Another branch added migrations too.", ...keep("when merging main in with git", "git checkout --theirs"), ...keep("when rebasing onto main with git", "git checkout --ours"), ...keep("after jj rebase onto main", "jj resolve --tool :ours"), "  Then run this branch's migrations after main's, locking them again:", dev), watched };
    }
    const read = readLock(lock);
    if ("newer" in read) return { dirs, error: refusal(`A newer Reylo wrote ${is}`, `  Its format is version ${read.newer}, and Reylo ${REYLO_VERSION} reads up to version ${LOCK_VERSION}.`, "  Upgrade Reylo to read it."), watched };
    if ("error" in read) {
      const line = /line (\d+)/.exec(read.error);
      return { dirs, error: refusal(`Reylo can't read ${is} as a lock`, line ? `  Its line ${line[1]} doesn't parse.` : `  It doesn't parse: ${read.error}.`, "  Write it again from a database that ran its migrations:", "    reylo migrate history pull"), watched };
    }
    const { entries } = read;
    names = entries.map((e) => e.name);
    // Only a name among the migrations read above is one (`links` in engine/migrate/src/commands.rs).
    const missing = names.find((n) => !migrations.includes(n));
    if (missing !== undefined) return { dirs, error: refusal(`The lock lists ${missing}, which isn't in ${shown}/migrations`, "  Restore it from a database that ran it:", "    reylo migrate history pull"), watched };
    // Each entry's checksum chains its file's text to the entry before it (`links` in engine/migrate/src/commands.rs).
    for (const [k, e] of entries.entries()) {
      const sql = readSqlFile(join(migrationsDir, e.name));
      const prev = k === 0 ? "" : entries[k - 1]!.sum;
      if (lockChecksum(prev, e.name, sql) === e.sum) continue;
      // Chained after an earlier entry, or as the first: moved there from another branch's lock.
      const parents: [string | undefined, string][] = [[undefined, ""], ...entries.slice(0, Math.max(k - 1, 0)).map((p): [string, string] => [p.name, p.sum])];
      const moved = parents.find(([, sum]) => sum !== prev && lockChecksum(sum, e.name, sql) === e.sum);
      const error = moved
        ? refusal(`The lock was merged out of order at ${e.name}`, `  It was locked ${moved[0] === undefined ? "first" : `right after ${moved[0]}`}. Keep main's lines, in main's order, and delete this branch's.`, "  Then run this branch's migrations after main's, locking them again:", dev)
        : refusal(`Migration ${e.name} changed after it was locked`, "  A database that ran the old text refuses it: if one did, put the change in a new migration instead.", "  If no database ran the old text, lock it as it now reads:", dev, "  If a database ran it, restore the text it ran:", "    reylo migrate history pull");
      return { dirs, error, watched: [...watched, ...names.map((n) => join(migrationsDir, n))] };
    }
    // A migration the lock doesn't list yet is a draft, which only development runs (`lock_problems`).
    const drafts = migrations.filter((n) => !names.includes(n));
    if (drafts.length) {
      const error = drafts.length === 1 ? refusal(`The lock doesn't list ${drafts[0]} yet`, "  Run it in development to lock it:", dev) : refusal(`The lock doesn't list ${drafts.length} migrations yet`, ...drafts.map((d) => `    ${d}`), "  Run them in development to lock them:", dev);
      return { dirs, error, watched: [...watched, ...migrations.map((n) => join(migrationsDir, n))] };
    }
    // The checksum of schema.sql from when the migrations last reached it, which a deploy holds it to (`stamp`). What `migrate.schema` declares is more than that file, even where it reads it.
    const schemaSum = project.schemaDeclared === undefined ? read.schema : undefined;
    if (schemaSum !== undefined && existsSync(schemaPath) && schemaChecksum(entries.at(-1)?.sum ?? "", readSqlFile(schemaPath)) !== schemaSum) {
      const error = refusal("The schema changed since the lock was written", `  The lock holds a checksum of ${shown}/schema.sql from when the migrations last matched it.`, "  If the schema changed, write and run a migration:", "    reylo migrate new <name>", dev, "  If only formatting or comments changed, update the lock:", dev);
      return { dirs, error, watched: [...watched, ...names.map((n) => join(migrationsDir, n))] };
    }
  } else {
    names = migrations;
  }
  const list = names.map((name) => ({ name, sql: readSqlFile(join(migrationsDir, name)) }));
  return { dirs, list, watched: [...watched, ...names.map((n) => join(migrationsDir, n))] };
}

/** The project's files a deploy reads, as they are, for `migrate(client)`: each entry of its migrations directory with a file's text (none for a directory, which the deploy names as a stray), its lock and its schema.sql; undefined for a project with no migrations directory. The deploy itself holds them to what it holds them to (src/migrate-host.ts). */
export async function projectFiles(root: string, reader?: Pick<Engine, "call">, env: Record<string, string | undefined> = process.env): Promise<{ files?: DeployFiles; error?: string; watched: string[]; dirs: string[] }> {
  // The deploy runs on a connection its caller gives, so the project's own is never read: a
  // `direct_url` that runs a command doesn't run it.
  const project = resolveProject(reader ?? (await projectEngine()), root, env, { urlGiven: true });
  const dir = dirname(project.cache);
  const migrationsDir = join(dir, "migrations");
  const lockPath = join(dir, "reylo.lock");
  const oldPath = join(dir, "reylo-lock.yaml");
  const schemaPath = join(dir, "schema.sql");
  // The project's own files and its env files, whose variables may name the directory or what the deploy leaves out.
  const watched = [...new Set([...project.watched, ...projectMarkers(root, env), lockPath, oldPath, schemaPath])];
  // The migrations directory, whose added and removed files change what is read as much as an edit does.
  const dirs = [migrationsDir];
  // A project file that couldn't be read may name another directory, whose migrations these aren't,
  // as may a `dir` that names a variable nothing sets; and the deploy reads `migrate.exclude` too.
  const unread = project.unread ?? project.need("dir") ?? project.need("migrate.exclude");
  if (unread !== undefined) return { dirs, watched, error: unread };
  const both = declaredBeside(project, schemaPath);
  if (both !== undefined) return { dirs, watched, error: both };
  if (!existsSync(migrationsDir)) return { dirs, watched };
  const names = readdirSync(migrationsDir).filter((name) => !name.startsWith(".")).sort(compareNames);
  // A migration's text, a link's as what it names; one that can't be read is refused, as the command
  // line refuses it. Any other entry's is left unread, its name alone for the deploy to name as a
  // stray: what it holds (a secrets file, say) is no business of a bundle that carries these.
  const files: [string, string][] = [];
  for (const name of names) {
    if (!isMigration(name)) {
      files.push([name, ""]);
      continue;
    }
    try {
      files.push([name, readSqlFile(join(migrationsDir, name))]);
    } catch (e) {
      return { dirs, watched, error: `Cannot read ${relative(project.root, join(migrationsDir, name)).split(sep).join("/")}: ${(e as Error).message}` };
    }
  }
  return {
    files: { files, ...(existsSync(lockPath) && { lock: readFileSync(lockPath, "utf8") }), ...(project.schemaDeclared === undefined && existsSync(schemaPath) && { schema: readSqlFile(schemaPath) }), ...(existsSync(oldPath) && { oldLock: true }), ...(project.exclude !== undefined && { exclude: project.exclude }) },
    watched: [...watched, ...names.map((name) => join(migrationsDir, name))],
    dirs,
  };
}

/**
 * The module that replaces src/embedded-migrations.ts in a bundle of the project at `root`, and what
 * the build watches: the files it read, which an edit to changes it, and the directories it listed,
 * which a file added or removed changes as well.
 *
 * With `named`, `root` is a directory the plugin's `project` option names, which the build was
 * told to take the migrations from: its project is the one that directory is in, whatever
 * `REYLO_CONFIG` says, and a directory that isn't there, or a project with no migrations, fails the
 * build with `error` rather than leaving `migrate` to find none when the bundle runs.
 */
export async function embeddedModule(root: string, named = false): Promise<{ code: string; watched: string[]; dirs: string[]; warning?: string; error?: string }> {
  const fallback = { watched: [join(root, ".reylo.yaml"), join(root, ".reylo.yml")], dirs: [join(root, "reylo")] };
  if (named && !statSync(root, { throwIfNoEntry: false })?.isDirectory()) {
    return { code: "", watched: [], dirs: [dirname(root)], error: `The project option names ${root}, which is not a directory: name a directory in the project whose migrations the bundle runs.` };
  }
  const env = named ? { ...process.env, REYLO_CONFIG: undefined } : process.env;
  try {
    const { list, error, watched, dirs } = await projectMigrations(root, env);
    const raw = await projectFiles(root, undefined, env);
    const value = error !== undefined ? { error } : list;
    const read = { watched: [...new Set([...watched, ...raw.watched])], dirs: [...new Set([...dirs, ...raw.dirs])] };
    // Whether the project has migrations at all is the migrations' reader's answer, which reads
    // nothing the deploy's files leave out, so an unset variable there can't hide a missing directory.
    if (named && error === undefined && list === undefined) {
      return { code: "", ...read, error: `The project option names ${root}, and its project has no migrations directory, ${dirs[0]}: name a directory in the project whose migrations the bundle runs.` };
    }
    return {
      code: `export const embedded = ${value === undefined ? "undefined" : JSON.stringify(value)};\nexport const files = ${raw.error !== undefined ? JSON.stringify({ error: raw.error }) : raw.files === undefined ? "undefined" : JSON.stringify(raw.files)};\n`,
      ...read,
    };
  } catch (e) {
    // A project whose files can't be read at all, as a `reylo/migrations` that is a file, gives
    // `migrate` the error to throw, and fails no build that never calls it.
    // The build says so too, and rebuilds once the project changes.
    const warning = `Reylo can't read the project's migrations: ${(e as Error).message}`;
    if (named) return { code: "", ...fallback, error: warning };
    const error = JSON.stringify({ error: warning });
    return { code: `export const embedded = ${error};\nexport const files = ${error};\n`, ...fallback, warning };
  }
}
