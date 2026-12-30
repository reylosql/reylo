import { reylo } from "reylo/adapters/mssql";
import { sqlserverPool, suites } from "./shared.ts";

let pool: Awaited<ReturnType<typeof sqlserverPool>> | undefined;
await suites("mssql", async () => (await pool?.close(), reylo((pool = await sqlserverPool("ba_mssql")))), () => pool!.close());
