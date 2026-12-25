import { MysqlDialect } from "kysely";
import { createPool } from "mysql2/promise";
import { mysqlDatabase, onBetterAuth } from "./shared.ts";

let pool = createPool({ uri: await mysqlDatabase("ba_base_mysql"), timezone: "Z" });
await onBetterAuth({
  name: "baseline mysql2",
  type: "mysql",
  open: async () => (await pool.end(), new MysqlDialect((pool = createPool({ uri: await mysqlDatabase("ba_base_mysql"), timezone: "Z" })) as never)),
});
