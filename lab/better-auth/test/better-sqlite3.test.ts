import Database from "better-sqlite3";
import { reylo } from "reylo/adapters/better-sqlite3";
import { suites } from "./shared.ts";

await suites("better-sqlite3", () => reylo(new Database(":memory:")));
