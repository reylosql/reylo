import postgres from "postgres";
import { reylo } from "reylo/adapters/postgres";
import { onReylo, pgDatabase } from "./shared.ts";

let sql: postgres.Sql | undefined;
// A client of its own for each schema: Postgres refuses the statements an open one prepared on the last.
const open = async () => (await sql?.end(), reylo((sql = postgres(await pgDatabase("ba_postgres_js"), { onnotice() {} }))));
await onReylo({ name: "postgres.js", open, onFinish: () => sql!.end() });
