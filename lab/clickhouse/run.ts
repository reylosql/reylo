import { createClient } from "@clickhouse/client";
import { reylo } from "reylo/adapters/clickhouse";
import query from "./query.sql";
import count from "./count.sql";
import insert from "./insert.sql";
import update from "./update.sql";
import remove from "./delete.sql";
import nested from "./nested.sql";
import cast from "./cast.sql";
import inList from "./in_list.sql";
import escaped from "./escaped.sql";
// DATABASE_URL is the one Reylo reads, `clickhouse+http://…`: the client takes it without `clickhouse+`.
const client = createClient({ url: process.env.DATABASE_URL!.replace(/^clickhouse\+/, "") });
const db = reylo(client);
// ClickHouse has no transaction to roll back: eve is inserted, renamed by a lightweight UPDATE and deleted again.
await db.run(insert, { id: 3, name: "eve" });
const after = await db.run(count, { pattern: "%" });
await db.run(update, { id: 3, name: "eva" });
const renamed = { ...(await db.run(cast, { id: 3, pattern: "ev%" })), email: (await db.run(query, { id: 3, skip: "" }))?.email };
await db.run(remove, { id: 3 });
const left = await db.run(count, { pattern: "%" });
// A BigInt, which JSON.stringify refuses, is printed with its `n`.
console.log(JSON.stringify({ dialect: query.dialect, ada: await db.run(query, { id: 1, skip: "" }), nobody: await db.run(query, { id: 99, skip: "" }), count: await db.run(count, { pattern: "a%" }), after, renamed, left, nested: await db.run(nested, { id: 1 }), inList: await db.run(inList, { roles: ["member"] }), escaped: await db.run(escaped, { id: 2 }) }, (_, v) => (typeof v === "bigint" ? `${v}n` : v)));
await client.close();
