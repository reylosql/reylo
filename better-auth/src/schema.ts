// The tables Better Auth needs, as a section of schema.sql that `npx auth generate` writes again.
import type { BetterAuthOptions } from "better-auth";
import { initGetModelName } from "@better-auth/core/db/adapter";
import { getAuthTables } from "better-auth/db";
import { getMigrations } from "better-auth/db/migration";
import { Kysely } from "kysely";
import { dialects } from "./dialect.ts";

const START = "-- better-auth: written by `npx auth generate`, which replaces everything down to the next line like this";
const END = "-- better-auth: end";

/** Every table of the auth config and its plugins, as Better Auth itself declares them: what it would run on an empty database. */
export async function tables(auth: BetterAuthOptions, dialect: keyof typeof dialects, usePlural = false): Promise<string> {
  const { type, empty } = dialects[dialect];
  const { compileMigrations } = await getMigrations({ ...auth, database: { db: new Kysely<any>({ dialect: empty() }), type } });
  // MySQL indexes every foreign key itself.
  return [...(await compileMigrations()).split(/;\s*/).filter(Boolean).map(lines), ...(dialect === "mysql" ? [] : unindexed(auth, usePlural))].join("\n\n");
}

/** An index for each foreign key a plugin declares without one, named as Better Auth names its own: deleting a user would read the whole table, and `reylo migrate new` refuses it. */
function unindexed(auth: BetterAuthOptions, usePlural: boolean): string[] {
  const schema = getAuthTables(auth), nameOf = initGetModelName({ usePlural, schema });
  return Object.entries(schema).flatMap(([key, { fields, indexes = [] }]) =>
    Object.entries(fields)
      .filter(([name, field]) => field.references && !field.index && !field.unique && !indexes.some((index) => index.fields[0] === name))
      .map(([name, { fieldName = name }]) => `create index "${nameOf(key)}_${fieldName}_idx" on "${nameOf(key)}" ("${fieldName}");`),
  );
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
