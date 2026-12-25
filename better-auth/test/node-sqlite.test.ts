import { DatabaseSync } from "node:sqlite";
import { reylo } from "reylo/adapters/node-sqlite";
import { onReylo } from "./shared.ts";

await onReylo({ name: "node:sqlite", open: () => reylo(new DatabaseSync(":memory:")) });
