import { createPool } from "mysql2/promise";
import { reylo } from "reylo/adapters/mysql2";
import { mysqlDatabase, onReylo } from "./shared.ts";

let pool = createPool({ uri: await mysqlDatabase("ba_mysql2"), timezone: "Z" });
await onReylo({
  name: "mysql2",
  open: async () => (await pool.end(), reylo((pool = createPool({ uri: await mysqlDatabase("ba_mysql2"), timezone: "Z" })))),
  onFinish: () => pool.end(),
});
