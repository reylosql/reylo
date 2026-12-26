// The tables Better Auth needs, as a section of schema.sql that `npx auth generate` writes again.
import type { BetterAuthOptions } from "better-auth";
import { initGetModelName } from "better-auth/adapters";
import { getAuthTables } from "better-auth/db";
import { getMigrations } from "better-auth/db/migration";
import { Kysely } from "kysely";
import { dialectEmpty, type Target } from "./dialect.ts";
import { fieldsOf } from "./fields.ts";

const START = "-- better-auth: written by `npx auth generate`, which replaces everything down to the end line";
const END = "-- better-auth: end";
/** The section in a file, whatever an earlier version wrote on its first line. */
const SECTION = /^-- better-auth: (?!end$)[^]*?^-- better-auth: end$/m;

type Database = Pick<Target, "database" | "type">;

/** What `npx auth generate` writes to `file`: all it holds, with the section up to date, or nothing where it is already. */
export async function schemaFile(file: string, auth: BetterAuthOptions, target: Database) {
  // Asked of the runtime, since a bundler for an edge runtime refuses to see it imported.
  const { readFile } = process.getBuiltinModule("node:fs/promises");
  const before = await readFile(file, "utf8").catch((error) => {
    if (error.code !== "ENOENT") throw error;
    return "";
  });
  const own = before.replace(SECTION, ""), made = tablesIn(own);
  // First, since the app's tables refer to its users, or last where it adds to tables the app keeps itself.
  const last = [...fieldsOf(auth).keys()].some((table) => made.has(table));
  const after = section(before, await tables(auth, target, own), last);
  return { path: file, code: after === before ? "" : after, overwrite: before !== "" };
}

/** Every table of the auth config and its plugins, as Better Auth itself declares them: what it would run on an empty database, less what `own`, the rest of the file, makes already. */
export async function tables(auth: BetterAuthOptions, { database, type }: Database, own = ""): Promise<string> {
  const { compileMigrations } = await getMigrations({ ...auth, database: { db: new Kysely<any>({ dialect: dialectEmpty(database) }), type } });
  const statements = (await compileMigrations()).replace(/;$/, "").split(";\n\n").filter(Boolean);
  const made = tablesIn(own), indexed = new Set(own.match(INDEX)?.map(indexOf));
  return [...statements, ...(database === "mysql" ? [] : unindexed(auth))]
    .flatMap((statement) => {
      const [, head, name] = TABLE.exec(statement) ?? [];
      if (!head) return indexed.has(indexOf(statement)) ? [] : [statement];
      const columns = parts(statement, head.length), theirs = made.get(name!), tail = statement.slice(head.length).replace(/^[^]*\)/, ")");
      if (!theirs) return [`${head}\n${columns.map((column) => `  ${column}`).join(",\n")}\n${tail}`];
      // The app keeps the table itself, as `reylo migrate init` writes one from its database.
      return columns.filter((column) => !theirs.has(nameOf(column))).map((column) => `alter table ${head.slice("create table ".length, -1).trim()} add ${database === "sqlserver" ? "" : "column "}${column}`);
    })
    .map((statement) => `${statement};`)
    .join("\n\n");
}

/** An index for each foreign key a plugin declares without one, named as Better Auth names its own: deleting a user would read the whole table, and `reylo migrate new` refuses it. MySQL makes one itself. */
function unindexed(auth: BetterAuthOptions): string[] {
  const schema = getAuthTables(auth), modelName = initGetModelName({ usePlural: false, schema });
  return Object.entries(schema).flatMap(([key, { fields, indexes = [] }]) =>
    Object.entries(fields)
      .filter(([name, field]) => field.references && !field.index && !field.unique && !indexes.some((index) => index.fields[0] === name))
      .map(([name, { fieldName = name }]) => `create index "${modelName(key)}_${fieldName}_idx" on "${modelName(key)}" ("${fieldName}")`),
  );
}

const NAME = String.raw`(?:[\w"\`[\]]+\.)?["\`[]?(\w+)["\`\]]?`;
const TABLE = new RegExp(String.raw`^(\s*create table (?:if not exists )?${NAME}\s*\()`, "im");
const COLUMN = new RegExp(String.raw`^\s*alter table (?:only )?${NAME}\s+add (?:column )?(?:if not exists )?["\`[]?(\w+)`, "gim");
const INDEX = /^\s*create (?:unique )?index\b[^;]*/gim;

/** A column's name, or a table's, without its quotes. */
const nameOf = (written: string) => /^["`[]?(\w*)/.exec(written)![1]!;

/** An index as its table and its columns, whatever its name. */
function indexOf(statement: string): string {
  const [, table, columns] = new RegExp(String.raw`\bon (?:only )?${NAME}(?: using \w+)?\s*\(([^]*)\)`, "i").exec(statement) ?? [];
  return `${table}(${columns?.split(",").map((column) => nameOf(column.trim()))})`;
}

/** The tables `sql` makes, each with its columns. */
function tablesIn(sql: string): Map<string, Set<string>> {
  const text = sql.replace(/--.*$/gm, ""), found = new Map<string, Set<string>>();
  for (const m of text.matchAll(new RegExp(TABLE, "gim"))) found.set(m[2]!, new Set(parts(text, m.index + m[0].length).map(nameOf)));
  for (const [, table, column] of text.matchAll(COLUMN)) found.get(table!)?.add(column!);
  return found;
}

/** What the commas part, from `start` in `sql` to the bracket that closes the one before it. */
function parts(sql: string, start: number): string[] {
  const found = [""];
  for (let i = start, depth = 0, quote = ""; i < sql.length; i++) {
    const c = sql[i]!;
    if (quote) quote = c === quote ? "" : quote;
    else if (c === "'" || c === '"' || c === "`") quote = c;
    else if (c === "(") depth++;
    else if (c === ")" && !depth--) break;
    else if (c === "," && !depth) {
      found.push("");
      continue;
    }
    found[found.length - 1] += c;
  }
  return found.map((part) => part.trim());
}

/** `file` with its section holding `sql`, a new one at its start or its end. */
export function section(file: string, sql: string, last = false): string {
  const own = `${START}\n${sql}\n${END}`;
  if (SECTION.test(file)) return file.replace(SECTION, () => own);
  if (!sql) return file;
  if (!file.trim()) return `${own}\n`;
  return last ? `${file.trimEnd()}\n\n${own}\n` : `${own}\n\n${file.trimStart()}`;
}
