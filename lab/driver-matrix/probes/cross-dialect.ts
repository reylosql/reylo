// A query of one database on another's client: the adapter refuses it before the driver is called,
// and an adapter refuses another driver's client. Run with ./setup.sh done: node probes/cross-dialect.ts
import { createRequire } from "node:module";
import { reylo as onMariadb } from "../../../src/adapters/mariadb.ts";
import { reylo as onPg } from "../../../src/adapters/pg.ts";
import { reylo as onPostgres } from "../../../src/adapters/postgres.ts";
import { defineQuery } from "../../../src/index.ts";
import { handWritten } from "../lib/hand-written.ts";

const require = createRequire(new URL("../package.json", import.meta.url));
const mariadb = require("mariadb-3");
const postgres = require("postgres-3");
const pgQ = defineQuery<any, any, "one", "postgres">({ dialect: "postgres", ...handWritten("select id, name from driver_matrix.people where id = :id", "postgres"), cardinality: "one" });
const myQ = defineQuery<any, any, "one", "mysql">({ dialect: "mysql", ...handWritten("select id, name from driver_matrix.people where id = :id", "mysql"), cardinality: "one" });
const sqQ = defineQuery<any, any, "one", "sqlite">({ dialect: "sqlite", ...handWritten("select id, name from people where id = :id", "sqlite"), cardinality: "one" });

const pool = mariadb.createPool({ host: "127.0.0.1", port: 33406, user: "root", password: "porg", database: "driver_matrix", allowPublicKeyRetrieval: true });
const sql = postgres(process.env.DM_PG_URL ?? "postgres://localhost:5432/postgres", { max: 1 });
for (const [label, p] of [
  ["mariadb Pool on a postgres query", () => onMariadb(pool).run(pgQ as never, { id: 1 } as never)],
  ["mariadb Pool on a sqlite query", () => onMariadb(pool).run(sqQ as never, { id: 1 } as never)],
  ["postgres.js sql on a mysql query", () => onPostgres(sql).run(myQ as never, { id: 1 } as never)],
  ["postgres.js sql on a sqlite query", () => onPostgres(sql).run(sqQ as never, { id: 1 } as never)],
  ["postgres.js sql passed to reylo/adapters/pg", async () => onPg(sql as never).run(pgQ, { id: 1 })],
  ["mariadb Pool on a mysql query, which runs", () => onMariadb(pool).run(myQ, { id: 1 })],
] as const) {
  try {
    console.log(label, "->", JSON.stringify(await p()));
  } catch (e) {
    console.log(label, "->", (e as Error).constructor.name, (e as Error).message.split("\n")[0]);
  }
}
await pool.end();
await sql.end();
