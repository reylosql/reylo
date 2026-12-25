import pg from "pg";
import { reylo } from "reylo/adapters/pg";
import { onReylo, pgDatabase } from "./shared.ts";

const pool = new pg.Pool({ connectionString: await pgDatabase("ba_pg") });
await onReylo({ name: "pg", open: async () => (await pool.query("drop schema public cascade; create schema public"), reylo(pool)), onFinish: () => pool.end() });
