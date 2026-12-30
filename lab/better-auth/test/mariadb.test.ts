import { createPool, type Pool } from "mariadb";
import { reylo } from "reylo/adapters/mariadb";
import { mysqlDatabase, suites } from "./shared.ts";

let pool: Pool | undefined;
await suites("mariadb", async () => (await pool?.end(), reylo((pool = createPool(`${(await mysqlDatabase("ba_mariadb")).replace("mysql:", "mariadb:")}?allowPublicKeyRetrieval=true`)))), () => pool!.end());
