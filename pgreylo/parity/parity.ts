// Every statement under `statements/`, analysed by the `reylo` binary over a connection and by
// `reylo.analyze` inside the server: the two analyses must be equal. Both run the same replay of the
// engine's (`replay::run`), so what this checks is the server's side of it, how pgreylo.c describes a
// statement and writes a value. With no scans: the plans a connection reads for its notes are the
// binary's own, and Reylo's `analyze()` leaves them out too.
//
//   REYLO_ENGINE_PATH=… DATABASE_URL=… node pgreylo/parity/parity.ts
//
// The database holds each directory's `setup.sql` and the extension; pgreylo/test/server.sh makes one.
import { readdirSync, readFileSync } from "node:fs";
import { dirname, join, relative } from "node:path";
import { fileURLToPath } from "node:url";
import { isDeepStrictEqual } from "node:util";
import { engine as engineOf } from "../../src/engine.ts";

const root = join(dirname(fileURLToPath(import.meta.url)), "statements");
const url = process.env.DATABASE_URL;
if (!url) throw new Error("DATABASE_URL names no database");

const engine = await engineOf("postgres");
const db = await engine.open(url);
const files = readdirSync(root, { recursive: true, encoding: "utf8" })
  .filter((f) => f.endsWith(".sql") && !f.endsWith("setup.sql"))
  .sort();
let different = 0;
for (const file of files) {
  const sql = readFileSync(join(root, file), "utf8");
  const client = JSON.parse(JSON.stringify(await db.analyze(sql, { scans: false })));
  const server = (await db.query("SELECT reylo.analyze($1::pg_catalog.text)", [sql]))[0]?.[0];
  if (isDeepStrictEqual(client, server)) continue;
  different++;
  console.log(`${relative(".", file)}\n  client: ${JSON.stringify(client)}\n  server: ${JSON.stringify(server)}`);
}
await db.close();
console.log(`${files.length} statements, ${different} analysed differently`);
process.exit(files.length === 0 || different ? 1 : 0);
