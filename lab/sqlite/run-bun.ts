import { Database } from "bun:sqlite";
import { reylo } from "reylo/adapters/bun-sqlite";
import query from "./query.sql";
const db = reylo(new Database(new URL("./lab.db", import.meta.url).pathname, { readonly: true }));
console.log(JSON.stringify({ runtime: "bun:sqlite", ada: db.run(query, { id: 1, pattern: "a%" }), nobody: db.run(query, { id: 99, pattern: "%" }) }));
