import { PGlite } from "@electric-sql/pglite";
import { reylo } from "reylo/adapters/pglite";
import { onReylo } from "./shared.ts";

const lite = new PGlite();
await onReylo({ name: "pglite", open: async () => (await lite.exec("drop schema public cascade; create schema public"), reylo(lite)) });
