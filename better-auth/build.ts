// Builds @reylosql/better-auth into dist/better-auth: src/ compiled to JavaScript with its
// declarations, the README, the license, and a package.json at reylo's version, whose peer reylo is.
// scripts/build.ts runs it with the other packages; it needs `nub install` here first.
//
//   nub better-auth/build.ts
import { execFileSync } from "node:child_process";
import { copyFileSync, cpSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { transformSync } from "esbuild";

const here = import.meta.dirname, root = join(here, ".."), dist = join(root, "dist", "better-auth");
const read = (path: string) => JSON.parse(readFileSync(path, "utf8"));
const { version, author, homepage, repository, bugs } = read(join(root, "package.json"));

rmSync(dist, { recursive: true, force: true });
execFileSync(process.execPath, [join(root, "node_modules/typescript/bin/tsc"), "-p", join(here, "tsconfig.build.json")], { stdio: "inherit" });
// The comments stay in the declarations, where an editor shows them.
for (const file of readdirSync(join(dist, "src")).filter((f) => f.endsWith(".js"))) {
  const path = join(dist, "src", file);
  writeFileSync(path, transformSync(readFileSync(path, "utf8"), { loader: "js", legalComments: "none" }).code);
}

const { private: _private, devDependencies: _dev, exports: _exports, ...rest } = read(join(here, "package.json"));
const built = {
  ...rest,
  version,
  author,
  homepage: `${homepage}/docs/better-auth`,
  repository: { ...repository, directory: "better-auth" },
  bugs,
  exports: { ".": { types: "./src/index.d.ts", default: "./src/index.js" } },
  sideEffects: false,
  // It reads what a reylo() of this version keeps for it.
  peerDependencies: { ...rest.peerDependencies, reylo: `^${version}` },
};
writeFileSync(join(dist, "package.json"), JSON.stringify(built, null, 2) + "\n");
copyFileSync(join(here, "README.md"), join(dist, "README.md"));
copyFileSync(join(root, "LICENSE"), join(dist, "LICENSE"));

// The built package as an app has it, among the packages it imports: it loads, and writes a schema.
const installed = join(here, "node_modules", ".built");
rmSync(installed, { recursive: true, force: true });
cpSync(dist, installed, { recursive: true });
const app = `
import { DatabaseSync } from "node:sqlite";
import { reylo } from "reylo/adapters/node-sqlite";
import { reyloAdapter } from "./src/index.js";
const { code } = await reyloAdapter(reylo(new DatabaseSync(":memory:")), { schema: "none.sql" })({}).createSchema({});
if (!code.includes('create table "user"')) throw new Error("the built package wrote no schema: " + code);
`;
writeFileSync(join(installed, "app.mjs"), app);
execFileSync(process.execPath, [join(installed, "app.mjs")], { stdio: "inherit" });
rmSync(installed, { recursive: true, force: true });
console.log(`dist/better-auth: package ${built.name}@${version}`);
