import postgres from "postgres";
import { reylo } from "reylo/adapters/postgres";
import query from "./query.sql";
const sql = postgres(process.env["DATABASE_URL"] ?? "postgres://localhost:5432/postgres");
const db = reylo(sql);
const ada = await db.run(query, { id: 1, name: "ada" });
console.log(JSON.stringify({ bundler: process.env["REYLO_BUNDLER"] ?? (typeof Bun === "undefined" ? "node" : "bun"), cardinality: query.cardinality, params: query.params, ada }));
await sql.end();
declare const Bun: unknown;
