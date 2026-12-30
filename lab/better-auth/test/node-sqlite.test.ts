import { DatabaseSync } from "node:sqlite";
import { reylo } from "reylo/adapters/node-sqlite";
import { suites } from "./shared.ts";

await suites("node:sqlite", () => reylo(new DatabaseSync(":memory:")));
