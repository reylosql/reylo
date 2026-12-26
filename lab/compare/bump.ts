// Pins every tool that has a newer stable release than the one its results came from, and prints those tools' ids for run.ts's `--only`: `node bump.ts`. With `--check` it writes nothing. It installs nothing, so it runs before node_modules exists.
import { createHash } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";

const here = import.meta.dirname;
const read = (file: string) => JSON.parse(readFileSync(resolve(here, file), "utf8"));
const write = (file: string, value: unknown) => writeFileSync(resolve(here, file), `${JSON.stringify(value, null, 2)}\n`);
const get = async (url: string, init?: RequestInit) => {
  const r = await fetch(url, init);
  if (!r.ok && r.status !== 302) throw new Error(`${url} answered ${r.status}`);
  return r;
};

const parts = (v: string) => v.split(".").map(Number);
const newest = (versions: string[]) => versions.filter((v) => /^\d+\.\d+\.\d+$/.test(v)).sort((a, b) => { const [x, y] = [parts(a), parts(b)]; return x[0] - y[0] || x[1] - y[1] || x[2] - y[2]; }).at(-1)!;
// The version npm installs with no version named, or the newest of one major.
async function npm(name: string, major?: number): Promise<{ version: string; dependencies?: Record<string, string> }> {
  const { versions, "dist-tags": tags }: any = await (await get(`https://registry.npmjs.org/${name}`, { headers: { accept: "application/vnd.npm.install-v1+json" } })).json();
  return versions[major === undefined ? tags.latest : newest(Object.keys(versions).filter((v) => parts(v)[0] === major))];
}
const github = async (repo: string) => (await get(`https://github.com/${repo}/releases/latest`, { redirect: "manual" })).headers.get("location")!.replace(/^.*\/v/, "");

// What a tool's newest release pins: `version` as its results write it, and the pins in package.json, pins.json and sqlx's Cargo.toml.
interface Release { version: string; npm?: Record<string, string>; pins?: Record<string, unknown>; crate?: string }
const packages = (...names: string[]) => async (): Promise<Release> => {
  const found = await Promise.all(names.map(async (name) => [name, (await npm(name)).version]));
  return { version: found[0][1], npm: Object.fromEntries(found) };
};
const TOOLS: Record<string, () => Promise<Release>> = {
  reylo: async () => ({ version: read("../../package.json").version }),
  sqlc: async () => {
    const [sqlc, plugin] = await Promise.all([github("sqlc-dev/sqlc"), github("sqlc-dev/sqlc-gen-typescript")]);
    const pinned = read("pins.json")["sqlc-gen-typescript"];
    const sha256 = plugin === pinned.version ? pinned.sha256 : createHash("sha256").update(Buffer.from(await (await get(`https://downloads.sqlc.dev/plugin/sqlc-gen-typescript_${plugin}.wasm`)).arrayBuffer())).digest("hex");
    return { version: `v${sqlc}, sqlc-gen-typescript ${plugin}`, pins: { sqlc, "sqlc-gen-typescript": { version: plugin, sha256 } } };
  },
  sqlx: async () => {
    const releases = (await (await get("https://index.crates.io/sq/lx/sqlx")).text()).trim().split("\n").map((l) => JSON.parse(l));
    const crate = newest(releases.filter((r) => !r.yanked).map((r) => r.vers));
    return { version: crate, crate };
  },
  pgtyped: packages("@pgtyped/cli", "@pgtyped/runtime"),
  // Prisma 8 has no TypedSQL, so its column stays on the newest Prisma 7.
  typedsql: async () => {
    const [cli, client] = await Promise.all([npm("prisma", 7), npm("@prisma/client", 7)]);
    return { version: cli.version, npm: { "prisma-7": `npm:prisma@${cli.version}`, "@prisma/client": client.version } };
  },
  safeql: packages("@ts-safeql/eslint-plugin"),
  sqlxts: async () => { const version = await github("JasonShin/sqlx-ts"); return { version, pins: { "sqlx-ts": version } }; },
  typesql: packages("typesql-cli"),
  postgrestypedsql: packages("postgres-typed-sql", "tsrs"),
  // The `prisma` command and the ORM's packages are of one release, which the command names.
  prisma: async () => {
    const cli = await npm("prisma");
    return { version: cli.version, npm: { prisma: cli.version, ...Object.fromEntries(Object.entries(cli.dependencies ?? {}).filter(([name]) => name.startsWith("@prisma/orm-"))) } };
  },
  drizzle: packages("drizzle-orm", "drizzle-kit"),
  kysely: packages("kysely", "kysely-codegen"),
  typeorm: packages("typeorm"),
};

const graded = read("results.json").tools;
const releases = await Promise.all(Object.entries(TOOLS).map(async ([id, release]) => ({ id, was: graded[id]?.version, ...(await release()) })));
const moved = releases.filter((r) => r.version !== r.was);
for (const r of moved) console.error(`${graded[r.id]?.name ?? r.id}: ${r.was} → ${r.version}`);
if (!process.argv.includes("--check")) {
  const manifest = read("package.json");
  for (const r of moved) Object.assign(manifest.dependencies, r.npm);
  manifest.dependencies = Object.fromEntries(Object.entries(manifest.dependencies).sort(([a], [b]) => (a < b ? -1 : 1)));
  write("package.json", manifest);
  write("pins.json", Object.assign(read("pins.json"), ...moved.map((r) => r.pins ?? {})));
  const crate = moved.find((r) => r.crate)?.crate;
  for (const file of crate ? ["tools/sqlx-check/Cargo.toml", "tools/sqlx-describe/Cargo.toml"] : []) writeFileSync(resolve(here, file), readFileSync(resolve(here, file), "utf8").replace(/^(sqlx = \{ version = ")=[^"]+/m, `$1=${crate}`));
}
console.log(moved.map((r) => r.id).join(","));
