import Database from "better-sqlite3";
import { reylo } from "reylo/adapters/better-sqlite3";
import { onReylo } from "./shared.ts";

await onReylo({ name: "better-sqlite3", open: () => reylo(new Database(":memory:")) });
