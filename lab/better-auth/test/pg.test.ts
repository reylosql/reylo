import pg from "pg";
import { reylo } from "reylo/adapters/pg";
import { pgDatabase, suites } from "./shared.ts";

const pool = new pg.Pool({ connectionString: await pgDatabase("ba_pg") });
await suites("pg", async () => (await pool.query("drop schema public cascade; create schema public"), reylo(pool)), () => pool.end());
