// Creates the database DATABASE_URL names, unless it exists, and the tables of setup.sql, with
// their rows.
import { readFile } from "node:fs/promises";
import { Database } from "reylo/mysql";

const url = process.env["DATABASE_URL"];
if (!url) throw new Error("Set DATABASE_URL, in .env or in the environment");

const server = new URL(url);
const database = decodeURIComponent(server.pathname.slice(1));
server.pathname = "/";

// one connection, since `use` is of the connection it runs on
const sql = new Database(server.href, { multipleStatements: true, connectionLimit: 1 });
await sql`create database if not exists ${sql(database)}`;
await sql`use ${sql(database)}`;
await sql.query(await readFile("setup.sql", "utf8"));
await sql.close();
console.log("created users and posts");
