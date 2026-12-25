import { reyloAdapter } from "@reylosql/better-auth";
import { betterAuth } from "better-auth";
import { organization } from "better-auth/plugins";
import { db } from "./db.ts";

export const auth = betterAuth({
  database: reyloAdapter(db),
  emailAndPassword: { enabled: true },
  plugins: process.env.ORG ? [organization()] : [],
});
