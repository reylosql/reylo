// The tables Better Auth needs, as a section of schema.sql that `npx auth generate` writes again.
import type { BetterAuthOptions } from "better-auth";
import { getMigrations } from "better-auth/db/migration";
import { Kysely } from "kysely";
import { dialects } from "./dialect.ts";

const START = "-- better-auth: written by `npx auth generate`, which replaces everything down to the next line like this";
const END = "-- better-auth: end";

/** Every table of the auth config and its plugins, as Better Auth itself declares them: what it would run on an empty database. */
export async function tables(auth: BetterAuthOptions, dialect: keyof typeof dialects): Promise<string> {
  const { type, empty } = dialects[dialect];
  const { compileMigrations } = await getMigrations({ ...auth, database: { db: new Kysely<any>({ dialect: empty() }), type } });
  return (await compileMigrations()).split(/;\s*/).filter(Boolean).map(lines).join("\n\n");
}

/** A `create table` with each column on its own line. */
function lines(statement: string): string {
  const [, head, body, tail] = /^(create table [^(]*\()(.*)(\)[^)]*)$/s.exec(statement) ?? [];
  if (!body) return `${statement};`;
  const parts = [""];
  let depth = 0, quoted = false;
  for (const c of body) {
    if (c === "'") quoted = !quoted;
    if (!quoted) depth += c === "(" ? 1 : c === ")" ? -1 : 0;
    if (c === "," && !depth && !quoted) parts.push("");
    else parts[parts.length - 1] += c;
  }
  return `${head}\n${parts.map((p) => `  ${p.trim()}`).join(",\n")}\n${tail};`;
}

/** `file` with its section holding `sql`. A new one goes first: it needs none of the app's tables, and they refer to its users. */
export function section(file: string, sql: string): string {
  const own = `${START}\n${sql}\n${END}`;
  const from = file.indexOf(START), to = file.indexOf(END, from);
  if (from < 0 || to < 0) return `${own}\n${file.trim() && `\n${file.trimStart()}`}`;
  return file.slice(0, from) + own + file.slice(to + END.length);
}
