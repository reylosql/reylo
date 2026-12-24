// The type check on Windows (windows.yml), through the packages `nub run build` writes: one project
// links dist/reylo, which finds the engine where an install puts it (dist/reylo/node_modules, a
// junction to dist/engine-win32-x64), and for each way a URL can name its database the loader
// analyzes its query as the type check does, `reylo analyze` through the package's command does
// too, and `tsc` types it. The engine opens the files a URL names itself, so each case names its
// database differently: relative, absolute, as a file URL, on another drive, on a `subst` drive,
// through a share, through a short (8.3) name, beside a writer holding a WAL open; and for Postgres
// the TLS files a URL or the environment names. With REYLO_WINDOWS_SQLSERVER set, it checks SQL Server
// alone, as Windows reaches one: a named instance whose port SQL Server Browser gives, a named pipe,
// and a LocalDB instance, each signed in to as the Windows user, in either spelling of the connection.
import { execSync, spawnSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, relative, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { DatabaseSync } from "node:sqlite";

const repo = resolve(import.meta.dirname, "..", "..");
const work = process.env.RUNNER_TEMP ?? tmpdir();
const project = join(work, "reylo-windows");
const failures: string[] = [];

// This fresh project has no lockfile. Link the compiler and Node types the frozen install
// already chose, so a new compiler release need not clear a second resolution's age check.
const link = (...path: string[]) => `link:${relative(project, join(repo, ...path)).replace(/\\/g, "/")}`;
rmSync(project, { recursive: true, force: true });
mkdirSync(join(project, "queries"), { recursive: true });
mkdirSync(join(project, "src"));
writeFileSync(join(project, "package.json"), JSON.stringify({
  name: "reylo-windows",
  private: true,
  type: "module",
  dependencies: { reylo: link("dist", "reylo") },
  devDependencies: {
    "@types/node": link("node_modules", "@types", "node"),
    typescript: link("node_modules", "typescript"),
  },
}, null, 2));
writeFileSync(join(project, "tsconfig.json"), JSON.stringify({
  compilerOptions: { target: "esnext", module: "nodenext", lib: ["esnext"], types: ["node"], strict: true, noEmit: true, skipLibCheck: true },
  contentMappers: [{ package: "reylo" }],
  include: ["src"],
}, null, 2));
writeFileSync(join(project, "queries", "get_user.sql"), "select id, name from users where id = :id");
writeFileSync(join(project, "src", "main.ts"), [
  `import { DatabaseSync } from "node:sqlite";`,
  `import { reylo } from "reylo/adapters/node-sqlite";`,
  `import getUser from "../queries/get_user.sql";`,
  `const db = reylo(new DatabaseSync(":memory:"));`,
  `const user = db.run(getUser, { id: 1 });`,
  `const name: string | undefined = user?.name;`,
  `// @ts-expect-error: the parameter is a number`,
  `db.run(getUser, { id: "one" });`,
  `// @ts-expect-error: no such column`,
  `user?.nope;`,
  `console.log(name);`,
  ``,
].join("\n"));
// The job names its binary in REYLO_ENGINE_PATH for the loader's tests; the check leaves it out, so
// that dist/reylo finds the engine as an install does.
const environment = { ...process.env };
delete environment.REYLO_ENGINE_PATH;
execSync("nub install --offline", { cwd: project, env: environment, stdio: "inherit" });
const modules = join(project, "node_modules");
const session = join(modules, "reylo", "src", "analyze.js");
const cli = join(modules, "reylo", "src", "cli.js");
const tscPath = join(modules, "typescript", "bin", "tsc");
for (const file of [session, cli, tscPath, join(modules, "@types", "node", "index.d.ts")]) {
  if (!existsSync(file)) throw new Error(`nub install succeeded but ${file} is missing`);
}

function run(command: string, args: string[], env: Record<string, string> = {}) {
  const r = spawnSync(command, args, { cwd: project, encoding: "utf8", env: { ...environment, ...env } });
  return { status: r.status, out: `${r.stdout ?? ""}${r.stderr ?? ""}${r.error ? String(r.error) : ""}` };
}

function sqliteDb(path: string, wal = false): DatabaseSync {
  mkdirSync(resolve(path, ".."), { recursive: true });
  rmSync(path, { force: true });
  const db = new DatabaseSync(path);
  if (wal) db.exec("pragma journal_mode = wal; pragma wal_autocheckpoint = 0");
  db.exec("create table users (id integer primary key, name text not null)");
  if (!wal) db.close();
  return db;
}

// The loader's analysis of the query, as the type check and the build steps make it: a session of
// the package's own, opened on the project as the content mapper opens one. An analysis that holds
// a diagnostic typed nothing, so it fails as a refusal does.
const loaderAnalysis = [
  `import { readFileSync } from "node:fs";`,
  `const { Session } = await import(process.argv[1]);`,
  `const session = await Session.open(process.cwd());`,
  `const outcome = await session.analyze(readFileSync("queries/get_user.sql", "utf8"));`,
  `await session.close();`,
  `const errors = outcome.ok ? outcome.analysis.diagnostics.map((d) => d.message) : [outcome.message];`,
  `console.log(errors.length ? errors.join("\\n") : "typed");`,
  `process.exit(errors.length ? 1 : 0);`,
].join("\n");
const sessionModule = pathToFileURL(session).href;

/**
 * One way to name the database: the loader must type the query, and so must `reylo analyze`, the
 * native binary's own reading of the project, which the package's command runs; for SQLite `tsc`
 * must too.
 */
function check(name: string, url: string, { env = {}, tsc = true, analyze = true, refused }: { env?: Record<string, string>; tsc?: boolean; analyze?: boolean; refused?: RegExp } = {}) {
  writeFileSync(join(project, ".reylo.yaml"), `direct_url: ${JSON.stringify(url)}\n`);
  rmSync(join(project, "reylo", ".cache"), { recursive: true, force: true });
  const loader = run(process.execPath, ["--input-type=module", "-e", loaderAnalysis, sessionModule], env);
  console.log(`\n== ${name}: ${url}\n${loader.out.trim()}`);
  if (refused) {
    if (loader.status !== 1 || !refused.test(loader.out)) failures.push(`${name}: the loader did not refuse it with ${refused}`);
    return;
  }
  if (loader.status !== 0) failures.push(`${name}: the loader's analysis exited ${loader.status}`);
  if (analyze) {
    const analyzed = run(process.execPath, [cli, "analyze", "queries/get_user.sql", "--format", "json"], env);
    console.log(`reylo analyze: ${analyzed.status}\n${analyzed.out.trim()}`);
    if (analyzed.status !== 0 || !analyzed.out.includes(`"sql":"select id, name from users where id = `)) failures.push(`${name}: reylo analyze exited ${analyzed.status}`);
  }
  if (!tsc) return;
  rmSync(join(project, "reylo", ".cache"), { recursive: true, force: true });
  const check = run(process.execPath, [tscPath, "--noEmit", "--runExternalCode"], env);
  console.log(`tsc: ${check.status}${check.out.trim() ? `\n${check.out.trim()}` : ""}`);
  if (check.status !== 0) failures.push(`${name}: tsc exited ${check.status}`);
}

const sqlserverOnly = !!process.env.REYLO_WINDOWS_SQLSERVER;
let subst: { status: number | null; out: string } | undefined;
if (!sqlserverOnly) {
// SQLite, from the project's own drive.
sqliteDb(join(project, "app.db"));
check("relative file:", "file:./app.db");
sqliteDb(join(project, "data", "app.db"));
check("relative sqlite: in a directory", "sqlite:data/app.db");
check("absolute, backslashes", `file:${join(project, "app.db")}`);
check("absolute, forward slashes", `sqlite:${join(project, "app.db").replace(/\\/g, "/")}`);
check("file URL", pathToFileURL(join(project, "app.db")).href);

// Another drive: the system's temporary directory when it is on one, and a `subst` drive always.
const other = join(tmpdir(), "reylo db é");
sqliteDb(join(other, "app.db"));
console.log(`\nproject on ${project.slice(0, 2)}, temporary directory ${tmpdir()}`);
check("another directory, a space and an accent in its name", `file:${join(other, "app.db")}`);
subst = run("subst", ["R:", other]);
if (subst.status === 0) check("a subst drive", "file:R:\\app.db");
else failures.push(`subst: ${subst.out}`);
const unc = `\\\\localhost\\${other.slice(0, 1)}$${other.slice(2)}\\app.db`;
if (existsSync(unc)) check("a share", `file:${unc}`);
else failures.push(`the share ${unc} cannot be read on this runner`);

// A writer holding the database in WAL mode, its table still in the -wal file.
const writer = sqliteDb(join(project, "wal.db"), true);
check("a WAL database beside its writer", "file:./wal.db");
writer.close();

// Postgres over TCP, with its TLS files named every way libpq reads them.
const pg = process.env.REYLO_WINDOWS_PG;
const certs = process.env.REYLO_WINDOWS_CERTS;
if (pg && certs) {
  const elsewhere = join(tmpdir(), "reylo certs");
  mkdirSync(elsewhere, { recursive: true });
  for (const f of ["root.crt", "client.crt", "client.key"]) copyFileSync(join(certs, f), join(elsewhere, f));
  mkdirSync(join(project, "certs"), { recursive: true });
  for (const f of ["root.crt", "client.crt", "client.key"]) copyFileSync(join(certs, f), join(project, "certs", f));
  const client = (dir: string) => `&sslcert=${encodeURIComponent(join(dir, "client.crt"))}&sslkey=${encodeURIComponent(join(dir, "client.key"))}`;
  check("Postgres, TLS files on another drive", `${pg}?sslmode=verify-full&sslrootcert=${encodeURIComponent(join(elsewhere, "root.crt"))}${client(elsewhere)}`, { tsc: false });
  check("Postgres, relative TLS files", `${pg}?sslmode=verify-ca&sslrootcert=certs/root.crt&sslcert=certs/client.crt&sslkey=certs/client.key`, { tsc: false });
  // Direct TLS, which the server takes only with the ALPN protocol `postgresql` (Postgres 17 and later).
  check("Postgres, direct TLS negotiation", `${pg}?sslmode=verify-full&sslnegotiation=direct&sslrootcert=${encodeURIComponent(join(elsewhere, "root.crt"))}${client(elsewhere)}`, { tsc: false });
  // libpq's TLS variables are never read: the server refuses a login with no certificate, and the refusal names them.
  check("Postgres, PGSSL* in the environment", pg, { tsc: false, env: { PGSSLMODE: "verify-ca", PGSSLROOTCERT: join(elsewhere, "root.crt"), PGSSLCERT: "certs\\client.crt", PGSSLKEY: join(project, "certs", "client.key") }, refused: /PGSSLMODE, PGSSLROOTCERT, PGSSLCERT and PGSSLKEY are set, and Reylo reads the connection from its URL alone/ });
  check("Postgres, NODE_EXTRA_CA_CERTS", `${pg}?sslrootcert=system${client(join(project, "certs"))}`, { tsc: false, env: { NODE_EXTRA_CA_CERTS: join(elsewhere, "root.crt") } });
  // MySQL over TCP and over a named pipe, as mysql2's socketPath names one on Windows; Postgres's
  // socket directory, which Node cannot open on Windows, is refused with what to write instead.
  check("MySQL over TCP", "mysql://root@127.0.0.1:23306/reylo_windows", { tsc: false });
  // The engine connects over TCP alone, and the loader bridges a named pipe to it (src/host-url.ts).
  check("MySQL, a named pipe", `mysql://root@localhost/reylo_windows?socketPath=${encodeURIComponent(String.raw`\\.\pipe\reylo-mysql`)}`, { tsc: false, analyze: false });
  check("Postgres, a socket directory", "postgres://postgres@/reylo_windows?host=/tmp", { tsc: false, refused: /names the Unix socket \/tmp\/\.s\.PGSQL\.5432, which Node cannot open on Windows/ });
}
}

// SQL Server Express's named instance, SQLEXPRESS, with TCP on a dynamic port that SQL Server
// Browser gives and named pipes on, and LocalDB's default instance: windows.yml's `sqlserver` job
// installs both, and the database reylo_windows on each.
if (sqlserverOnly) {
  check("SQL Server, a named instance through SQL Server Browser, as the Windows user", String.raw`Server=localhost\SQLEXPRESS;Database=reylo_windows;Integrated Security=true;TrustServerCertificate=true`, { tsc: false });
  check("SQL Server, a named instance as a URL", "sqlserver://localhost/SQLEXPRESS/reylo_windows?integratedSecurity=true&trustServerCertificate=true", { tsc: false });
  check("SQL Server, this machine as . and a named pipe", String.raw`Data Source=np:.\SQLEXPRESS;Initial Catalog=reylo_windows;Trusted_Connection=True;TrustServerCertificate=True`, { tsc: false });
  check("SQL Server, a pipe's whole path", String.raw`Server=\\.\pipe\MSSQL$SQLEXPRESS\sql\query;Database=reylo_windows;Integrated Security=SSPI;TrustServerCertificate=true`, { tsc: false });
  // As Visual Studio's templates write it: LocalDB, which encrypts nothing, so Encrypt=true asks no more of it.
  check("SQL Server, LocalDB", String.raw`Server=(localdb)\MSSQLLocalDB;Database=reylo_windows;Trusted_Connection=True;MultipleActiveResultSets=true`, { tsc: false });
  // A connection Reylo can't make is refused, saying why.
  check("SQL Server, a named instance with no Browser to ask", String.raw`Server=127.0.0.2\NOPE;Database=reylo_windows;Integrated Security=true;Connect Timeout=5`, { tsc: false, analyze: false, refused: /SQL Server Browser on 127\.0\.0\.2 \(UDP port 1434\) gave no port for the instance NOPE/ });
}

if (subst?.status === 0) run("subst", ["R:", "/D"]);
console.log(failures.length ? `\n${failures.length} failed:\n${failures.map((f) => `- ${f}`).join("\n")}` : "\nevery case passed");
process.exit(failures.length ? 1 : 0);
