import postgres from "postgres";
import { reylo } from "reylo/adapters/postgres";

export const db = reylo(postgres(process.env["DATABASE_URL"]!));
