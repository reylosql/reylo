import postgres from "postgres";
import { reylo } from "reylo/postgres";

export const db = reylo(postgres(process.env["DATABASE_URL"]!));
