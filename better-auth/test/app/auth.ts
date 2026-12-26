// The auth config `npx auth generate` reads (test/generate.test.ts).
import { DatabaseSync } from "node:sqlite";
import { betterAuth } from "better-auth";
import { organization } from "better-auth/plugins";
import { reylo } from "reylo/adapters/node-sqlite";
import { reyloAdapter } from "../../src/index.ts";

export const auth = betterAuth({
  database: reyloAdapter(reylo(new DatabaseSync(process.env.APP_DATABASE!))),
  secret: "0123456789abcdefghijklmnopqrstuvwxyzABCD",
  baseURL: "http://localhost",
  plugins: process.env.ORGANIZATIONS ? [organization()] : [],
});
