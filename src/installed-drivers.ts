// The drivers a project runs on, which a module a build step writes passes its define function
// (src/loader.ts), so that the app's bundle holds the code of the drivers it can run on and no
// other's, and which the type check prepares each SQLite statement on (src/sqlite-drivers.ts).
//
// A driver is kept where the project's package.json declares it, which a bundler watches, so that a
// module is built again when it changes; `js.drivers` in the project file names them outright. The
// SQLite drivers no package brings (node:sqlite's, D1 and a Durable Object's storage) are small,
// and the code that uses them can't be read for certain, so every SQLite module passes them unless
// `js.drivers` says otherwise; Bun's are kept where Bun's lockfile, its types or a `packageManager`
// naming Bun say the app runs on it. The declarations are read from the app being built, the
// package the bundler builds, and from the `.sql` file's own package, each workspace package either
// depends on, followed by name through the workspace, and the workspace's root. Leaving out a
// driver the app runs on refuses its queries, where taking in one too many costs only its bytes, so
// an app that declares no driver of the dialect (one that declares only a wrapper such as
// drizzle-orm, or a driver its tests use, or no package.json at all) says nothing of which driver it
// has, and its modules pass every one, as does a build rooted at a workspace's root.
import { existsSync, lstatSync, readdirSync, readFileSync } from "node:fs";
import { dirname, join, matchesGlob, relative, resolve, sep } from "node:path";
import type { Dialect } from "./definition.ts";
import { listedChildren, stamp, workspaceDirectory, type FileStamp } from "./file-stamp.ts";
import { observeMembership, observeVersion, type BuildInputs } from "./build-inputs.ts";

/**
 * A driver as "reylo/module" exports it, the names that declare it, any one of which brings it, and
 * whether it is a wrapper over another driver, which says nothing of which one the app has. A name
 * is a package's, or one of `UNPACKAGED`. The names are what `js.drivers` takes, wrappers' aside.
 */
type Entry = readonly [driver: string, names: readonly string[], wrapper?: true];

/** Each dialect's drivers, in the order they are tried. */
export const DRIVERS = {
  postgres: [
    ["effectDriver", ["effect"], true],
    ["slonikDriver", ["slonik"]],
    ["drizzlePostgresDriver", ["drizzle-orm"], true],
    ["knexDriver", ["knex"], true],
    ["pgPromiseDriver", ["pg-promise"]],
    ["pgliteDriver", ["@electric-sql/pglite"]],
    // Neon's Pool and Client and @vercel/postgres's are pg's shape, and pg-promise hands out pg's Pool (db.$pool).
    ["pgDriver", ["pg", "@neondatabase/serverless", "@vercel/postgres", "@neondatabase/vercel-postgres-compat", "pg-promise", "pg-mem"]],
    ["neonDriver", ["@neondatabase/serverless", "@vercel/postgres", "@neondatabase/vercel-postgres-compat"]],
    ["postgresJsDriver", ["postgres"]],
    ["bunPostgresDriver", ["bun"]],
  ],
  mysql: [
    ["knexDriver", ["knex"], true],
    ["bunMysqlDriver", ["bun"]],
    ["mariadbDriver", ["mariadb"]],
    ["mysql2Driver", ["mysql2"]],
    ["planetscaleDriver", ["@planetscale/database"]],
  ],
  sqlite: [
    ["knexDriver", ["knex"], true],
    ["effectSqliteDriver", ["effect"], true],
    ["durableObjectDriver", ["durable-object"]],
    ["sqliteWasmDriver", ["@sqlite.org/sqlite-wasm"]],
    ["sqlJsDriver", ["sql.js", "sql.js-fts5"]],
    // node:sqlite's way, which better-sqlite3, bun:sqlite, libsql's Database and Turso's compat Database share.
    ["syncSqliteDriver", ["node:sqlite", "better-sqlite3", "bun:sqlite", "libsql", "@tursodatabase/database", "@tursodatabase/database-wasm"]],
    // Bun.sql on SQLite.
    ["bunSqliteDriver", ["bun"]],
    // @tursodatabase/serverless's compat client is libSQL's shape.
    ["libsqlDriver", ["@libsql/client", "@libsql/client-wasm", "@tursodatabase/serverless"]],
    // With @tursodatabase/serverless, Turso Cloud's HTTP client, which this driver refuses by name.
    ["tursoDriver", ["@tursodatabase/database", "@tursodatabase/database-wasm", "@tursodatabase/sync", "@tursodatabase/serverless"]],
    ["sqlitePackageDriver", ["sqlite"]],
    ["sqlite3Driver", ["sqlite3", "@vscode/sqlite3"]],
    ["d1Driver", ["d1"]],
  ],
} as const satisfies Partial<Record<Dialect, readonly Entry[]>>;

/** A name that declares a SQLite driver, wrappers' aside: what the type check prepares a statement on (src/sqlite-drivers.ts). */
export type SqliteDriverName = Exclude<(typeof DRIVERS.sqlite)[number][1][number], "knex" | "effect">;

/** The names no package brings: those every module passes, and Bun's, which it passes where the app runs on Bun. */
export const UNPACKAGED: Readonly<Record<string, "always" | "bun">> = { "node:sqlite": "always", d1: "always", "durable-object": "always", "bun:sqlite": "bun", bun: "bun" };

/**
 * Cloudflare's tools, any one of which declares D1 and Durable Objects, whatever its tests or its
 * build use it for: the app runs on Cloudflare, so its other drivers are the ones it declares.
 */
export const CLOUDFLARE = ["wrangler", "miniflare", "@cloudflare/vite-plugin", "@cloudflare/vitest-pool-workers", "@cloudflare/workers-types", "@opennextjs/cloudflare", "@sveltejs/adapter-cloudflare", "@astrojs/cloudflare", "@nuxthub/core", "@react-router/cloudflare", "@remix-run/cloudflare"];

/**
 * The packages that bring another driver's, by the names of the drivers they bring: an adapter or a
 * framework that runs the app's queries on that driver and hands out its client. Prisma's adapters
 * run them on the driver they are named for, Astro DB's `db` and Payload's SQLite adapter on
 * libSQL's client, and Effect SQL's clients on the driver each wraps.
 */
export const CARRIERS = {
  postgres: { "@prisma/adapter-pg": "pg", "@payloadcms/db-postgres": "pg", "@prisma/adapter-neon": "@neondatabase/serverless", "@payloadcms/db-vercel-postgres": "@vercel/postgres" },
  mysql: { "@prisma/adapter-mariadb": "mariadb", "@effect/sql-mysql2": "mysql2", "@prisma/adapter-planetscale": "@planetscale/database" },
  sqlite: {
    "@prisma/adapter-better-sqlite3": "better-sqlite3",
    "@effect/sql-sqlite-node": "better-sqlite3",
    "@prisma/adapter-libsql": "@libsql/client",
    "@astrojs/db": "@libsql/client",
    "@payloadcms/db-sqlite": "@libsql/client",
    "@effect/sql-libsql": "@libsql/client",
    "@libsql/kysely-libsql": "@libsql/client",
    "@effect/sql-sqlite-bun": "bun:sqlite",
  },
} as const satisfies { postgres: Record<string, string>; mysql: Record<string, string>; sqlite: Record<string, SqliteDriverName | readonly SqliteDriverName[]> };

const entries = (dialect: Dialect): readonly Entry[] | undefined => (DRIVERS as Partial<Record<Dialect, readonly Entry[]>>)[dialect];
/** The names each package of `CARRIERS` brings on `dialect`. */
const carriers = (dialect: Dialect): ReadonlyMap<string, readonly string[]> => new Map(Object.entries((CARRIERS as Partial<Record<Dialect, Record<string, string | readonly string[]>>>)[dialect] ?? {}).map(([carrier, brings]) => [carrier, typeof brings === "string" ? [brings] : brings]));

/** The names `js.drivers` takes on `dialect`, a driver's own and those of the packages that bring one, wrappers' aside; undefined for a dialect whose run time takes one client. */
export function driverNames(dialect: Dialect): string[] | undefined {
  const all = entries(dialect);
  if (!all) return undefined;
  return [...new Set([...all.filter(([, , wrapper]) => !wrapper).flatMap(([, names]) => names), ...carriers(dialect).keys()])];
}

/** The packages that bring `name`'s driver on `dialect` (`CARRIERS`). */
export function carriersOf(dialect: Dialect, name: string): string[] {
  return [...carriers(dialect)].filter(([, brings]) => brings.includes(name)).map(([carrier]) => carrier);
}

/** `names`, with the driver each package of `CARRIERS` brings beside it. */
function withCarried(dialect: Dialect, names: Iterable<string>): Set<string> {
  const map = carriers(dialect);
  const out = new Set<string>();
  for (const name of names) {
    out.add(name);
    for (const brought of map.get(name) ?? []) out.add(brought);
  }
  return out;
}

type Manifest = { name?: string; packageManager?: string; engines?: Record<string, string>; workspaces?: string[] | { packages?: string[] }; dependencies?: Record<string, string>; devDependencies?: Record<string, string>; optionalDependencies?: Record<string, string>; peerDependencies?: Record<string, string> };

/** Only a workspace member's absent manifest is shared. A nearer manifest of an
 * individual SQL file still belongs to that query, even in a listed directory. */
export type WorkspaceListing = {
  /** A literal selector checks only its named members, not their parent's listing. */
  identity?: string;
  children: string | undefined;
  /** Undefined outside the workspace patterns, null for a candidate without a manifest. */
  manifest?: FileStamp | null;
  /** Immediate members. Their manifests identify them across same-name swaps. */
  members?: Map<string, FileStamp>;
};

type WorkspacePaths = {
  root?: string;
  /** Listings that can gain or lose a package directory. */
  directories: string[];
  /** Immediate subdirectories at discovery, before the loader awaits emission. */
  listings: ReadonlyMap<string, WorkspaceListing>;
  /** Other directories checked for package.json. Watch only the file, not its directory. */
  manifestDirs: string[];
};
export type WatchInputs = WorkspacePaths & { watched: string[]; missing: string[] };

/** Keep the inputs even where a file is missing, doesn't parse, or the answer is undefined. */
class Inputs {
  stamps = new Map<string, FileStamp | undefined>();
  listings = new Map<string, WorkspaceListing>();
  absentFromListing = new Set<string>();
  prefixes = new Map<string, boolean>();
  reconcileMembership?: () => boolean;
  private validated = new WeakSet<object>();

  /** The listing and literal-prefix choices that cannot be checked by file stamps alone. */
  readonly membershipCurrent = (): boolean => this.listingsCurrent();
  readonly membershipAtBuildEnd = (): boolean => this.listingsCurrent() || (this.reconcileMembership?.() ?? false);

  private listingsCurrent(): boolean {
    for (const [path, present] of this.prefixes) if (isDirectory(path) !== present) return false;
    for (const path of this.absentFromListing) if (existsSync(path)) return false;
    for (const [dir, listing] of this.listings) {
      if (listedChildren(dir) !== listing.children) return false;
    }
    return true;
  }

  constructor(build?: object) {
    if (build) this.validated.add(build);
  }

  record(path: string): boolean {
    if (!this.stamps.has(path)) this.stamps.set(path, this.absentFromListing.has(path) ? undefined : stamp(path));
    return this.stamps.get(path) !== undefined;
  }

  text(file: string): string {
    if (!this.record(file)) return "";
    try {
      return readFileSync(file, "utf8");
    } catch {
      return "";
    }
  }

  manifest(dir: string): Manifest | undefined {
    try {
      return JSON.parse(this.text(join(dir, "package.json"))) as Manifest;
    } catch {
      return undefined;
    }
  }

  /** A recursive workspace may have thousands of inputs. Check this snapshot once per build,
   * or on every lookup where the host has no build boundary. */
  current(build?: object): boolean {
    if (build && this.validated.has(build)) return true;
    for (const [path, present] of this.prefixes) if (isDirectory(path) !== present) return false;
    for (const [path, before] of this.stamps) {
      if (!this.absentFromListing.has(path) && stamp(path)?.version !== before?.version) return false;
    }
    if (build) this.validated.add(build);
    return true;
  }

  /** Validate a newly read snapshot before comparing it with an earlier one. */
  stable(): boolean { return this.current() && this.listingsCurrent(); }
}

const cache = new Map<string, { read: Read; inputs: Inputs[]; paths: WorkspacePaths | undefined }>();
const workspaces = new Map<string, { packages: ReturnType<typeof workspacePackages>; inputs: Inputs }>();
/**
 * The names an app declares, those it declares for its run time apart (a runtime dependency, or
 * Cloudflare's drivers by any of its tools: not a devDependency otherwise), and whether it runs on
 * Bun; undefined where nothing says (no package.json, or an app that is a workspace's root).
 */
type Read = { names: Set<string>; runtime: Set<string>; bun: boolean } | undefined;

/**
 * The drivers of `dialect` the app at `app` declares, in the order they are tried, and the files
 * that say so, which a bundler watches, so that the module is written again when the app adds a
 * driver. The package of the `.sql` file in `dir` is read beside the app's; with `workspace`, every
 * package of the app's workspace is, for a file any of them may import (`reylo generate
 * typescript`'s). `declared`, the project file's `js.drivers`, names the drivers outright, and a
 * wrapper is still kept where a package brings it, or where nothing says. `null` is a module no
 * bundler builds (Node's preload, Jest), whose size is nothing to anyone: it passes every driver.
 * A host with a bounded build passes a fresh `build` object for each build, never a dev server's
 * lifetime. Undefined for a dialect whose module names no drivers.
 */
export function installedDrivers(dialect: Dialect, app: string | null, options: { dir?: string | undefined; declared?: readonly string[] | undefined; workspace?: boolean; build?: object | undefined; fresh?: boolean; inputs?: BuildInputs | undefined; membership?: boolean } = {}): ({ drivers: string[] } & WatchInputs) | undefined {
  const all = entries(dialect);
  if (!all) return undefined;
  const { dir, declared, workspace = false } = options;
  const owners = new Inputs();
  const inputs = [owners];
  const appDir = app === null ? undefined : nearest(resolve(app), owners);
  const sqlDir = appDir && dir !== undefined ? nearest(resolve(dir), owners) : undefined;
  const result = appDir === undefined ? undefined : readApp(appDir, sqlDir, workspace, options.build, options.fresh);
  if (result) inputs.push(...result.inputs);
  const read = result?.read;
  const names = withCarried(dialect, read?.names ?? []);
  const has = (name: string) => names.has(name) || UNPACKAGED[name] === "always" || (read?.bun === true && UNPACKAGED[name] === "bun");
  const keep = (() => {
    if (app === null) return all;
    if (declared !== undefined) {
      const named = withCarried(dialect, declared);
      return all.filter(([, from, wrapper]) => from.some((n) => (wrapper ? read === undefined || has(n) : named.has(n))));
    }
    // A driver's name among what the app declares for its run time says which driver it runs on; a
    // wrapper, Bun and a package only its tests or scripts use (a devDependency) do not.
    const runtime = withCarried(dialect, read?.runtime ?? []);
    const evidence = read !== undefined && all.some(([, from, wrapper]) => !wrapper && from.some((n) => runtime.has(n)));
    return evidence ? all.filter(([, from]) => from.some(has)) : all;
  })();
  const watched = new Set<string>(), missing = new Set<string>();
  for (const input of inputs) {
    if (options.inputs && options.membership) observeMembership(options.inputs, input.membershipCurrent, input.membershipAtBuildEnd);
    for (const [path, present] of input.prefixes) if (!present) missing.add(path);
    for (const [path, value] of input.stamps) {
      if (options.inputs && !input.listings.has(path) && !input.absentFromListing.has(path)) observeVersion(options.inputs, path, value?.version);
      if (value === undefined) missing.add(path);
      else if (!input.listings.has(path)) watched.add(path);
    }
  }
  return { drivers: keep.map(([driver]) => driver), watched: [...watched], missing: [...missing], ...(result?.paths ?? { directories: [], listings: new Map(), manifestDirs: [] }) };
}

/** Resolve owners afresh: a nearer manifest can appear under a cached package. */
function nearest(from: string, inputs: Inputs): string | undefined {
  for (let d = from; ; d = dirname(d)) {
    if (inputs.record(join(d, "package.json"))) return d;
    if (dirname(d) === d) return undefined;
  }
}

function workspaceAt(root: string, build?: object) {
  let entry = workspaces.get(root);
  if (!entry?.inputs.current(build)) {
    const inputs = new Inputs(build);
    entry = { packages: workspacePackages(root, inputs), inputs };
    workspaces.set(root, entry);
  }
  return entry;
}

/** A watch can observe two different listings with the same directory stamp.
 * Retire the shared snapshot, even if a timer already refreshed it since the SQL load. */
export function workspaceWatch(root: string, watched: WatchInputs["listings"]) {
  return {
    invalidate: () => workspaces.delete(root),
    listings() {
      // A parent event can precede creation of a new member's manifest. Until the
      // next SQL load attaches watches, check newly discovered directories directly.
      const current = workspaces.get(root)?.packages.paths.listings;
      if (current && current !== watched) {
        for (const [dir, listing] of current) {
          if (!listing.identity || watched.get(dir)?.identity === listing.identity) continue;
          if ((listing.manifest === null && stamp(join(dir, "package.json"))) || listedChildren(dir) !== listing.children) {
            workspaces.delete(root);
            break;
          }
        }
      }
      return workspaceAt(root).packages.paths.listings;
    },
  };
}

/** One decision per pair of packages. Decisions in the same workspace share its membership and inputs. */
function readApp(appDir: string, sqlDir: string | undefined, workspace: boolean, build?: object, fresh = false) {
  const key = `${appDir}\0${sqlDir ?? appDir}\0${workspace}`;
  const hit = cache.get(key);
  const current = !hit?.paths?.root || workspaces.get(hit.paths.root)?.packages.paths === hit.paths;
  if (!fresh && hit && current && hit.inputs.every((input) => input.current(build))) return hit;
  const files = new Inputs(build);
  const inputs = [files];
  const found = workspaceRoot(appDir, files);
  if (fresh && found !== undefined) workspaces.delete(found);
  let members = undefined;
  if (found !== undefined && (found !== appDir || workspace)) {
    const entry = workspaceAt(found, build);
    inputs.push(entry.inputs);
    members = entry.packages;
  }
  // A workspace whose packages don't include the app, as one in a directory above its repository, isn't its.
  const root = found === appDir || members?.member(appDir) ? found : undefined;
  // A build rooted at a workspace's root builds whichever of its apps it is given, which the root does not say.
  const read = root === appDir && !workspace ? undefined : dependencies(appDir, sqlDir, workspace, files, root, members);
  const result = { read, inputs, paths: members?.paths };
  cache.set(key, result);
  return result;
}

function dependencies(appDir: string, sqlDir: string | undefined, workspace: boolean, files: Inputs, root: string | undefined, members: ReturnType<typeof workspacePackages> | undefined): Read {
  const packages = root ? members!.byName : new Map<string, string>();
  const names = new Set<string>();
  const runtime = new Set<string>();
  let bun = false;
  const seen = new Set<string>();
  /**
   * Adds every dependency the package at `d` declares, and those of each workspace package it
   * depends on, by name, alias or `workspace:`, `file:` or `link:` spec: a workspace installs a
   * member's devDependencies too, where a bundler resolves its imports.
   */
  const add = (d: string) => {
    if (seen.has(d)) return;
    seen.add(d);
    const m = files.manifest(d);
    if (!m) return;
    if ((typeof m.packageManager === "string" && m.packageManager.startsWith("bun@")) || m.engines?.bun !== undefined) bun = true;
    for (const [deps, isRuntime] of [[m.dependencies, true], [m.optionalDependencies, true], [m.peerDependencies, true], [m.devDependencies, false]] as const) {
      for (const [key, spec] of Object.entries(deps ?? {})) {
        // An alias, `"pg8": "npm:pg@^8"`, imports as its key and installs the package it names.
        const target = typeof spec === "string" ? /^(?:npm|workspace):((?:@[^/@.][^/@]*\/)?[^@./][^@]*)(?:@|$)/.exec(spec)?.[1] : undefined;
        // A path, `workspace:../libs/db` or `file:../libs/db`, is the package there.
        const path = typeof spec === "string" ? (/^workspace:(\.{1,2}\/.*|\/.*)$/.exec(spec) ?? /^(?:file|link):(.+)$/.exec(spec))?.[1] : undefined;
        for (const name of target === undefined ? [key] : [key, target]) {
          // A package of the name of a driver that has none (npm's `bun` installs Bun) declares nothing.
          if (UNPACKAGED[name] !== undefined) continue;
          names.add(name);
          if (isRuntime) runtime.add(name);
        }
        const local = path !== undefined ? resolve(d, path) : (packages.get(key) ?? (target === undefined ? undefined : packages.get(target)));
        if (local !== undefined) add(local);
      }
    }
  };
  add(appDir);
  // The `.sql` file's own package, which an app may reach by a path rather than a dependency.
  if (sqlDir !== undefined) add(sqlDir);
  // A file every package of the workspace may import is each one's, named or not.
  if (workspace && root) for (const d of members!.dirs) add(d);
  // A workspace's root declares what every package of it resolves.
  if (root !== undefined) add(root);
  // Cloudflare's tools declare its drivers, which no package brings.
  if (CLOUDFLARE.some((t) => names.has(t))) for (const set of [names, runtime]) for (const name of ["d1", "durable-object"]) set.add(name);
  if (names.has("@types/bun") || names.has("bun-types")) bun = true;
  for (const d of new Set([appDir, ...(root === undefined ? [] : [root])])) {
    for (const f of ["bun.lock", "bun.lockb", "bunfig.toml"]) {
      if (files.record(join(d, f))) bun = true;
    }
  }
  return { names, runtime, bun };
}

/** The root of the workspace `dir` is in: the nearest directory at or above it with a pnpm-workspace.yaml, a package.json that lists workspaces, or a deno.json that does. */
function workspaceRoot(dir: string, files: Inputs): string | undefined {
  for (let d = dir; ; d = dirname(d)) {
    // pnpm keeps a lone package's settings in a pnpm-workspace.yaml too, with no packages.
    if (/^packages\s*:/m.test(files.text(join(d, "pnpm-workspace.yaml")))) return d;
    if (files.manifest(d)?.workspaces !== undefined) return d;
    for (const deno of ["deno.json", "deno.jsonc"]) {
      if (/"workspace"\s*:/.test(files.text(join(d, deno)))) return d;
    }
    if (dirname(d) === d) return undefined;
  }
}

/** The packages of the workspace at `root`, from the globs its pnpm-workspace.yaml, package.json or deno.json lists: their directories, and those with a name by it. */
function workspacePackages(root: string, files: Inputs) {
  const globs: string[] = [];
  const text = (f: string) => files.text(join(root, f));
  const yaml = text("pnpm-workspace.yaml");
  if (yaml) {
    // `packages:` as a block list, indented or not, comments between its items, or as a flow list.
    const at = yaml.search(/^packages\s*:/m);
    if (at >= 0) {
      const rest = yaml.slice(at).replace(/^packages\s*:/, "");
      const flow = /^\s*\[([^\]]*)\]/.exec(rest);
      if (flow) globs.push(...flow[1]!.split(","));
      else for (const line of rest.split("\n").slice(1)) {
        if (/^\s*(?:#.*)?$/.test(line)) continue;
        const item = /^\s*-\s*(.+?)\s*(?:#.*)?$/.exec(line);
        if (!item) break;
        globs.push(item[1]!);
      }
    }
  }
  for (const f of ["package.json", "deno.json", "deno.jsonc"]) {
    const t = text(f);
    if (!t) continue;
    try {
      const m = JSON.parse(f === "package.json" ? t : t.replace(/^\s*\/\/.*$/gm, "")) as { workspaces?: string[] | { packages?: string[] }; workspace?: string[] };
      const ws = Array.isArray(m.workspaces) ? m.workspaces : (m.workspaces?.packages ?? m.workspace ?? []);
      globs.push(...ws.filter((w): w is string => typeof w === "string"));
    } catch {}
  }
  const patterns = globs.map((g) => g.trim().replace(/^["']|["']$/g, "")).map((g) => (g.startsWith("!") ? `!${clean(g.slice(1))}` : clean(g))).filter((g) => g && g !== "!");
  const included = patterns.filter((g) => !g.startsWith("!"));
  const excluded = patterns.filter((g) => g.startsWith("!")).map((g) => g.slice(1));
  // A directory is a member where a pattern includes it and none excludes it, however deep it is,
  // matched as the package managers match it, by its package.json: `apps/old/**` takes `apps/old`.
  const member = (dir: string) => {
    const file = `${relative(root, dir).split(sep).join("/")}/package.json`;
    const matches = (glob: string) => matchesGlob(file, `${glob}/package.json`);
    return included.some(matches) && !excluded.some(matches);
  };
  const byName = new Map<string, string>();
  const dirs: string[] = [];
  const manifestDirs: string[] = [];
  const literal = new Map<string, WorkspaceListing>();
  // Prune only simple patterns. Expansion and normalization can erase a literal prefix,
  // as in apps/{../packages,web}/*, so decide before descending into any part of a pattern.
  const walk = included.map((pattern) => {
    const parts = pattern.split("/");
    return parts.every((part) => /^[\w@*?-][\w@.*?-]*$/.test(part)) ? parts : ["**"];
  });
  for (const d of directories(root, 10, walk, files)) {
    if (!member(d)) continue;
    const listing = files.listings.get(d);
    if (!listing) manifestDirs.push(d);
    const manifest = join(d, "package.json");
    files.record(manifest);
    const before = files.stamps.get(manifest);
    if (listing) listing.manifest = before ?? null;
    if (!before) continue;
    const path = dirname(d);
    let parent = files.listings.get(path) ?? literal.get(path);
    if (!parent) literal.set(path, (parent = { children: undefined }));
    (parent.members ??= new Map()).set(d, before);
    dirs.push(d);
    const name = files.manifest(d)?.name;
    if (name) byName.set(name, d);
  }
  // A changed listing can be an output directory rather than a package. Walk again only
  // in that case, and compare actual members while checking that the new walk stayed stable.
  files.reconcileMembership = () => {
    const nextFiles = new Inputs();
    const next = workspacePackages(root, nextFiles);
    if (!nextFiles.stable() || next.dirs.length !== dirs.length) return false;
    for (const name of ["pnpm-workspace.yaml", "package.json", "deno.json", "deno.jsonc"]) {
      const path = join(root, name);
      if (nextFiles.stamps.get(path)?.version !== files.stamps.get(path)?.version) return false;
    }
    const before = new Set(dirs);
    return next.dirs.every((dir) => before.has(dir) && nextFiles.stamps.get(join(dir, "package.json"))?.version === files.stamps.get(join(dir, "package.json"))?.version);
  };
  // The directories array identifies one validated workspace snapshot across apps and SQL files.
  return { byName, dirs, member, paths: { root, directories: [...files.listings.keys()], listings: new Map([...files.listings, ...literal]), manifestDirs } };
}

/** A workspace glob as written, without a leading `./` or a trailing `/`. */
function clean(glob: string): string {
  return glob.replace(/^\.\//, "").replace(/\/+$/, "");
}

/** Like a directory entry, without following symbolic links. */
function isDirectory(path: string): boolean {
  try {
    return lstatSync(path, { throwIfNoEntry: false })?.isDirectory() ?? false;
  } catch {
    return false;
  }
}

/** Walk literal prefixes directly: packages/* needs only the listing of packages, not the root
 * or the trees below its members. Leave complex globs to the full walk and matchesGlob. */
function directories(dir: string, depth: number, patterns: string[][], files: Inputs): string[] {
  if (!depth || !patterns.length) return [];
  const heads = patterns.map((parts) => parts[0]!);
  let names: string[];
  if (heads.every((head) => !/[*?]/.test(head))) {
    names = [...new Set(heads)].filter(workspaceDirectory).filter((name) => {
      const path = join(dir, name);
      const present = isDirectory(path);
      files.prefixes.set(path, present);
      return present;
    });
  } else {
    if (files.record(dir)) files.listings.set(dir, { identity: files.stamps.get(dir)!.identity, children: undefined });
    try {
      const entries = readdirSync(dir, { withFileTypes: true });
      // The directory stamp already covers creation. Keep the missing path for watchers, but
      // stat a listed entry even if it's a dangling symlink: its target can appear elsewhere.
      // A filesystem can fold non-ASCII names differently from JavaScript (e.g. package.jſon).
      if (!entries.some((e) => /[^\x00-\x7f]|^package\.json$/i.test(e.name))) files.absentFromListing.add(join(dir, "package.json"));
      names = entries.filter((e) => e.isDirectory() && workspaceDirectory(e.name)).map((e) => e.name);
      const listing = files.listings.get(dir);
      if (listing) listing.children = JSON.stringify(names.toSorted());
    } catch {
      return [];
    }
  }
  return names.flatMap((name) => {
    const rest = heads.includes("**") ? [["**"]] : patterns
      .filter((parts) => parts.length > 1 && (parts[0] === "*" || matchesGlob(name, parts[0]!)))
      .map((parts) => parts.slice(1));
    const path = join(dir, name);
    return [path, ...directories(path, depth - 1, rest, files)];
  });
}
