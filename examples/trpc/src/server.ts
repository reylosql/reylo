import { readFileSync } from "node:fs";
import { createServer } from "node:http";
import { initTRPC } from "@trpc/server";
import { createHTTPHandler } from "@trpc/server/adapters/standalone";
import { Pool } from "pg";
import listTasks from "./list_tasks.sql";

const connectionString = process.env.DATABASE_URL;
if (!connectionString) throw new Error("Set DATABASE_URL in .env or in the environment");
const pool = new Pool({ connectionString });

const t = initTRPC.create();
const router = t.router({
  tasks: t.procedure.query(() => listTasks.run(pool)),
});
export type AppRouter = typeof router;

const trpc = createHTTPHandler({ router, basePath: "/trpc/" });
const html = readFileSync("index.html");
const script = readFileSync("dist/client.js");
const server = createServer((req, res) => {
  const path = req.url?.split("?")[0];
  if (path?.startsWith("/trpc/")) return trpc(req, res);
  if (path === "/") return res.writeHead(200, { "Content-Type": "text/html; charset=utf-8" }).end(html);
  if (path === "/client.js") return res.writeHead(200, { "Content-Type": "text/javascript" }).end(script);
  res.writeHead(404).end();
});
server.listen(Number(process.env.PORT ?? 3000), "127.0.0.1", () => {
  const address = server.address();
  if (address && typeof address !== "string") console.log(`http://127.0.0.1:${address.port}`);
});
