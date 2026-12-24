import mysql from "mysql2/promise";
import { reylo } from "reylo/adapters/mysql2";
import query from "./query.sql";
import count from "./count.sql";
import insert from "./insert.sql";
import nested from "./nested.sql";
import positional from "./positional.sql";
import escaped from "./escaped.sql";
const conn = await mysql.createConnection(process.env.DATABASE_URL ?? "mysql://root:porg@127.0.0.1:33306/porg");
const db = reylo(conn);
await conn.beginTransaction();
const inserted = await db.run(insert, { name: "eve", email: null });
const after = await db.run(count, { pattern: "%" });
await conn.rollback();
// A BigInt, which JSON.stringify refuses, is printed with its `n`.
console.log(JSON.stringify({ dialect: query.dialect, ada: await db.run(query, { id: 1, skip: "" }), nobody: await db.run(query, { id: 99, skip: "" }), count: await db.run(count, { pattern: "a%" }), inserted, after, nested: await db.run(nested, { id: 1 }), positional: await db.run(positional, { 1: 1, 2: "a%" }), escaped: await db.run(escaped, { id: 1 }) }, (_, v) => (typeof v === "bigint" ? `${v}n` : v)));
await conn.end();
