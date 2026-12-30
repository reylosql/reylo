// Creates app.db, with the tables of setup.sql and their rows.
import { readFileSync, rmSync } from "node:fs";
import { DatabaseSync } from "reylo/sqlite";

rmSync("app.db", { force: true });
const sql = new DatabaseSync("app.db");
sql.exec(readFileSync("setup.sql", "utf8"));
sql.close();
console.log("created app.db");
