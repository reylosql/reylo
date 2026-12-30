import { createPool, type Pool } from "mysql2/promise";
import { reylo } from "reylo/adapters/mysql2";
import { mysqlDatabase, suites } from "./shared.ts";

let pool: Pool | undefined;
await suites("mysql2", async () => (await pool?.end(), reylo((pool = createPool({ uri: await mysqlDatabase("ba_mysql2"), timezone: "Z" })))), () => pool!.end());
