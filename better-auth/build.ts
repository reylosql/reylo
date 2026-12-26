// Builds @reylosql/better-auth into dist/better-auth: src/ compiled to JavaScript with its
// declarations, the README, the license, and a package.json at reylo's version, whose peer reylo is.
// scripts/build.ts runs it with the other packages; it needs `nub install` here first.
//
//   nub better-auth/build.ts
import { execFileSync, spawnSync } from "node:child_process";
import { copyFileSync, cpSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { transformSync } from "esbuild";

const here = import.meta.dirname, root = join(here, ".."), dist = join(root, "dist", "better-auth");
const read = (path: string) => JSON.parse(readFileSync(path, "utf8"));
const { version, author, homepage, repository, bugs, engines } = read(join(root, "package.json"));

rmSync(dist, { recursive: true, force: true });
execFileSync(process.execPath, [join(root, "node_modules/typescript/bin/tsc"), "-p", join(here, "tsconfig.build.json")], { stdio: "inherit" });
// The comments stay in the declarations, where an editor shows them.
for (const file of readdirSync(join(dist, "src")).filter((f) => f.endsWith(".js"))) {
  const path = join(dist, "src", file);
  writeFileSync(path, transformSync(readFileSync(path, "utf8"), { loader: "js", legalComments: "none" }).code);
}

const { private: _private, scripts: _scripts, devDependencies: _dev, exports: _exports, ...rest } = read(join(here, "package.json"));
const built = {
  ...rest,
  version,
  author,
  homepage: `${homepage}/docs/better-auth`,
  repository: { ...repository, directory: "better-auth" },
  bugs,
  engines,
  exports: { ".": { types: "./src/index.d.ts", default: "./src/index.js" } },
  sideEffects: false,
  // It reads what a reylo() keeps for it, which a patch release alone leaves as it is.
  peerDependencies: { ...rest.peerDependencies, reylo: `~${version}` },
};
writeFileSync(join(dist, "package.json"), JSON.stringify(built, null, 2) + "\n");
copyFileSync(join(here, "README.md"), join(dist, "README.md"));
copyFileSync(join(root, "LICENSE"), join(dist, "LICENSE"));

// The built package as an app has it, among the packages it imports: it type-checks with the
// declarations of its own read whole, loads, and writes a schema.
const installed = join(here, "node_modules", ".built");
rmSync(installed, { recursive: true, force: true });
cpSync(dist, installed, { recursive: true });
const app = `import { DatabaseSync } from "node:sqlite";
import { betterAuth } from "better-auth";
import { reylo } from "reylo/adapters/node-sqlite";
import { reyloAdapter } from "./src/index.js";

export const auth = betterAuth({ database: reyloAdapter(reylo(new DatabaseSync(":memory:")), { schema: "none.sql" }), secret: "0123456789abcdefghijklmnopqrstuvwxyzABCD", baseURL: "http://localhost" });
const { adapter } = await auth.$context;
const schema = await adapter.createSchema?.({}, "none.sql");
if (!schema?.code.includes('create table "user"')) throw new Error("the built package wrote no schema: " + schema?.code);
`;
writeFileSync(join(installed, "app.ts"), app);
for (const [module, moduleResolution] of [["nodenext", "nodenext"], ["esnext", "bundler"]]) {
  const options = ["--noEmit", "--strict", "--skipLibCheck", "false", "--target", "esnext", "--lib", "esnext,dom", "--types", "node", "--allowImportingTsExtensions", "--module", module!, "--moduleResolution", moduleResolution!];
  const { stdout, status } = spawnSync(process.execPath, [join(root, "node_modules/typescript/bin/tsc"), ...options, "app.ts"], { cwd: installed, encoding: "utf8" });
  // An error in another package's own declarations is not this one's.
  const own = stdout.split("\n").filter((line) => /^(?:app\.ts|src\/)/.test(line));
  if (own.length || (status && !stdout)) throw new Error(`an app does not type-check under ${moduleResolution}:\n${own.join("\n")}`);
}
writeFileSync(join(installed, "app.mjs"), transformSync(app, { loader: "ts" }).code);
execFileSync(process.execPath, [join(installed, "app.mjs")], { stdio: "inherit" });
rmSync(installed, { recursive: true, force: true });
console.log(`dist/better-auth: package ${built.name}@${version}`);
