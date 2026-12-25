import postgres from "postgres";
import { reylo } from "reylo/adapters/postgres";

export const sql = postgres(process.env.DATABASE_URL!, { onnotice() {} });
export const db = reylo(sql);
