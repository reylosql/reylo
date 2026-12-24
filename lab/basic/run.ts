import postgres from "postgres";
import { reylo } from "reylo/adapters/postgres";
import query from "./query.sql";
import nested from "./nested.sql";
import count from "./count.sql";
import grouped from "./grouped.sql";
const sql = postgres(process.env["DATABASE_URL"] ?? "postgres://localhost:5432/postgres");
const db = reylo(sql);
const ada = await db.run(query, { id: 1, name: "ada" });
const nobody = await db.run(query, { id: 999, name: "x" });
const { value: curried } = await db.try(query, { id: 1, name: "ada" });
const adaNested = await db.run(nested, { id: 1 });
const counted = await db.run(count, { role: "member" });
const group = await db.run(grouped, { id: 1 });
// A 64-bit integer is a BigInt, which JSON.stringify refuses: printed with its `n`.
const bigints = (_: string, v: unknown) => (typeof v === "bigint" ? `${v}n` : v);
console.log(JSON.stringify({ params: query.params, cardinality: query.cardinality, ada, nobody, curried, keys: Object.keys(query["~standard"]), adaNested, counted, group }, bigints));
await sql.end();
