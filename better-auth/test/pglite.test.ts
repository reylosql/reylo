import { PGlite } from "@electric-sql/pglite";
import { reylo } from "reylo/adapters/pglite";
import { suites } from "./shared.ts";

const lite = new PGlite();
await suites("pglite", async () => (await lite.exec("drop schema public cascade; create schema public"), reylo(lite)));
