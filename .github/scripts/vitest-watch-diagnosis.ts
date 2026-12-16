// Temporary: loops the watch-mode test of tests/jest.test.ts and records each event Vitest's watcher
// saw, to find what starts a run before the type check has written its new entry.
//   nub .github/scripts/vitest-watch-diagnosis.ts <minutes> <ms between the migration and the type check>
import { spawn } from "node:child_process";
import { appendFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { Session } from "../../src/analyze.ts";

const root = fileURLToPath(new URL("../..", import.meta.url));
const lab = join(root, "lab/jest");
const [minutes, stall] = process.argv.slice(2).map(Number) as [number, number];
const logs = mkdtempSync(join(tmpdir(), "watch-diagnosis-"));
const until = Date.now() + minutes * 60_000;
const kinds: Record<string, number> = {};
let runs = 0, failures = 0, stuck = 0, early = 0;

const config = (log: string) => `import reylo from "reylo/vite";
import { appendFileSync, statSync } from "node:fs";
import { basename, join } from "node:path";
const log = (m) => appendFileSync(${JSON.stringify(log)}, Date.now() + " vitest " + m + "\\n");
const times = (p) => { try { const s = statSync(p); return " size=" + s.size + " a=" + Math.round(s.atimeMs) + " m=" + Math.round(s.mtimeMs) + " c=" + Math.round(s.ctimeMs); } catch (e) { return " " + e.code; } };
const r = reylo();
const load = r.load.handler;
r.load = { ...r.load, async handler(id, ...rest) {
  const sql = id.endsWith(".sql");
  if (sql) log("load start");
  const res = await load.call(this, id, ...rest);
  if (sql) log("load end " + (/"(many|maybeOne|one)"/.exec(res?.code ?? "")?.[1] ?? "?"));
  return res;
} };
const debug = { name: "debug", configureServer(server) {
  log("server");
  server.watcher.on("ready", () => log("ready"));
  server.watcher.on("raw", (e, p, d) => { const at = String(d?.watchedPath ?? ""); const full = p && basename(at) !== p ? join(at, String(p)) : at; log("raw " + e + " " + full + times(full)); });
  server.watcher.on("all", (e, p) => log("all " + e + " " + p));
  server.watcher.on("change", (p) => log("change " + p));
} };
export default { plugins: [r, debug], test: { globals: true, fsModuleCache: true } };
`;

while (Date.now() < until) {
  const log = join(logs, `${runs}.log`);
  const note = (m: string) => appendFileSync(log, `${Date.now()} test ${m}\n`);
  const dir = mkdtempSync(join(tmpdir(), "reylo-vitest-"));
  mkdirSync(`${dir}/node_modules`, { recursive: true });
  symlinkSync(`${lab}/node_modules/vitest`, `${dir}/node_modules/vitest`);
  symlinkSync(root, `${dir}/node_modules/reylo`);
  writeFileSync(`${dir}/package.json`, `{ "private": true }\n`);
  writeFileSync(`${dir}/.reylo.yaml`, "direct_url: file:./app.db\n");
  writeFileSync(`${dir}/vitest.config.mjs`, config(log));
  writeFileSync(`${dir}/by-email.sql`, "select id, name from users where email = :email\n");
  writeFileSync(`${dir}/by-email.test.mjs`, `import { appendFileSync } from "node:fs";\nimport query from "./by-email.sql";\ntest("by-email", () => appendFileSync(new URL("./seen.txt", import.meta.url), query.cardinality + "\\n"));\n`);
  const exec = (sql: string) => { const db = new DatabaseSync(`${dir}/app.db`); db.exec(sql); db.close(); };
  exec("create table users (id integer primary key, name text not null, email text)");
  const seen = () => (existsSync(`${dir}/seen.txt`) ? readFileSync(`${dir}/seen.txt`, "utf8").trim().split("\n") : []);
  const typeCheck = async () => {
    const session = await Session.open(realpathSync(dir), {});
    try { await session.analyze(readFileSync(`${dir}/by-email.sql`, "utf8")); } finally { await session.close(); }
  };
  await typeCheck();
  note("type check 1 done");
  const watch = spawn(process.execPath, [`${lab}/node_modules/vitest/vitest.mjs`, "--watch"], { cwd: dir, env: { ...process.env, NO_COLOR: "1", NODE_OPTIONS: "--no-warnings " }, stdio: ["ignore", "pipe", "pipe"] });
  let output = "";
  watch.stdout.on("data", (chunk) => (output += chunk));
  watch.stderr.on("data", (chunk) => (output += chunk));
  const wait = async (lines: number) => { for (const end = Date.now() + 30_000; seen().length < lines && Date.now() < end; ) await sleep(100); };
  await wait(1);
  note("run 1 seen");
  exec("create unique index users_email on users(email)");
  note("migrated");
  if (stall) await sleep(stall);
  note("type check 2 start");
  await typeCheck();
  note("type check 2 done");
  await wait(2);
  const at2 = JSON.stringify(seen());
  note(`run 2 seen ${at2}`);
  for (const end = Date.now() + 10_000; seen().at(-1) !== "maybeOne" && Date.now() < end; ) await sleep(100);
  const later = JSON.stringify(seen());
  watch.kill();
  const lines = readFileSync(log, "utf8").trim().split("\n");
  const start = Number(lines[0]!.split(" ")[0]);
  const from = lines.findIndex((l) => l.endsWith("vitest load start"));
  const to = lines.findIndex((l) => l.endsWith("test type check 2 start"));
  const short = (l: string) => l.replaceAll(/[A-Za-z]:\\[^ ]*reylo-vitest-[^\\ ]*\\?/g, "").replaceAll(/\/[^ ]*reylo-vitest-[^/ ]*\/?/g, "").replaceAll(/[0-9a-f]{32}-[0-9a-f]{16}/g, "<entry>").replace(/^\d+/, (t) => String(Number(t) - start)).replaceAll(/([amc])=(\d{13})/g, (_, k, t) => `${k}=${Number(t) - start}`);
  // What Vitest can rerun for before the new entry: a change to any file but the database and the runs' own list.
  const before = lines.slice(from, to).map(short).filter((l) => / vitest (change|all|raw) /.test(l) && !/seen\.txt|app\.db|node_modules/.test(l));
  for (const l of before) { const k = l.replace(/^\d+ vitest /, "").replace(/ size=.*/, ""); kinds[k] = (kinds[k] ?? 0) + 1; }
  const changed = before.some((l) => / vitest change /.test(l));
  if (changed) early++;
  const failed = at2 !== `["many","maybeOne"]`;
  if (failed) failures++;
  if (!later.endsWith(`"maybeOne"]`)) stuck++;
  const reruns = [...output.matchAll(/RERUN\s+(\S+ x\d+)/g)].map((m) => short(m[1]!));
  if (failed || changed) console.log(`${failed ? "FAIL" : "early"} stall=${stall} #${runs} at2=${at2} later=${later} reruns=${JSON.stringify(reruns)} restarted=${/Restarting/.test(output)}\n${lines.map((l) => "    " + short(l)).join("\n")}`);
  runs++;
  try { rmSync(dir, { recursive: true, force: true }); } catch {}
}
console.log(`SUMMARY stall=${stall} runs=${runs} failures=${failures} never-corrected=${stuck} early-change=${early}\n${Object.entries(kinds).sort((a, b) => b[1] - a[1]).slice(0, 40).map(([k, n]) => `    ${n} ${k}`).join("\n")}`);
