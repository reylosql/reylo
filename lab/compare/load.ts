// Loads the schema and its rows into a fresh database on each server and into a SQLite file, and writes their URLs to .out/urls.env, which run.ts reads: `load.ts <postgres server url> <mysql server url>`.
import { mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { DatabaseSync } from "node:sqlite";
import mysql from "mysql2/promise";
import pg from "pg";

const here = import.meta.dirname;
const [pgServer, mysqlServer] = process.argv.slice(2);
const files = (db: string) => [`schema/${db}.sql`, `schema/${db}-seed.sql`].map((f) => readFileSync(resolve(here, f), "utf8"));
const at = (url: string, database: string) => Object.assign(new URL(url), { pathname: `/${database}` }).href;
mkdirSync(resolve(here, ".out"), { recursive: true });

const postgres = at(pgServer, "compare");
for (const [url, statements] of [[pgServer, ["drop database if exists compare", "create database compare"]], [postgres, files("postgres")]] as const) {
  const client = new pg.Client(url);
  await client.connect();
  for (const s of statements) await client.query(s);
  await client.end();
}
const connection = await mysql.createConnection({ uri: mysqlServer, multipleStatements: true });
for (const s of ["drop database if exists compare; create database compare; use compare", ...files("mysql")]) await connection.query(s);
await connection.end();
const sqlite = resolve(here, ".out/compare.db");
rmSync(sqlite, { force: true });
const file = new DatabaseSync(sqlite);
for (const s of files("sqlite")) file.exec(s);
file.close();

const urls = `COMPARE_PG=${postgres}\nCOMPARE_MYSQL=${at(mysqlServer, "compare")}\nCOMPARE_SQLITE=${sqlite}\n`;
writeFileSync(resolve(here, ".out/urls.env"), urls);
process.stdout.write(urls);
