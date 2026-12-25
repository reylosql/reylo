// What the same tests give on Better Auth's own adapter.
import { PostgresDialect } from "kysely";
import pg from "pg";
import { onBetterAuth, pgDatabase } from "./shared.ts";

const pool = new pg.Pool({ connectionString: await pgDatabase("ba_base_pg") });
await onBetterAuth({ name: "baseline pg", type: "postgres", open: async () => (await pool.query("drop schema public cascade; create schema public"), new PostgresDialect({ pool })), onFinish: () => {} });
