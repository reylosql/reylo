import postgres from "postgres";
import { reylo } from "reylo/adapters/postgres";
import { pgDatabase, suites } from "./shared.ts";

let sql: postgres.Sql | undefined;
// A client of its own for each schema: Postgres refuses the statements an open one prepared on the last.
await suites("postgres.js", async () => (await sql?.end(), reylo((sql = postgres(await pgDatabase("ba_postgres_js"), { onnotice() {} })))), () => sql!.end());
