import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createClient } from "@libsql/client";
import { reylo } from "reylo/adapters/libsql";
import { onReylo } from "./shared.ts";

const dir = mkdtempSync(join(tmpdir(), "reylo-better-auth-"));
let n = 0;
await onReylo({ name: "libsql", open: () => reylo(createClient({ url: `file:${join(dir, `${++n}.db`)}` })) });
