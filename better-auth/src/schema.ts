// What `npx auth generate` adds to schema.sql: the tables, columns and indexes the database lacks,
// which Better Auth finds by reading it. What the file holds already is the app's, and stays as it is.
import type { BetterAuthOptions } from "better-auth";
import { getMigrations } from "better-auth/db/migration";
import { Kysely } from "kysely";
import { dialectOn, type Handle, type Target } from "./dialect.ts";

/** The file with what the database lacks added, or no code where it lacks nothing. */
export async function schemaFile(file: string, auth: BetterAuthOptions, target: Target, db: Handle) {
  // Asked of the runtime, since a bundler for an edge runtime refuses to see them imported.
  const { readFile } = process.getBuiltinModule("node:fs/promises"), { resolve } = process.getBuiltinModule("node:path");
  // The generator writes a relative path under its own --cwd, which this is never told, and only what replaces a file to an absolute one. So the file read here is the one written.
  const path = resolve(file);
  const before = await readFile(path, "utf8").catch((error) => {
    if (error.code !== "ENOENT") throw error;
    return "";
  });
  const { statements, created } = await lacking(auth, target, db);
  const users = created.includes(auth.user?.modelName ?? "user");
  const text = before.replaceAll("\r\n", "\n");
  if (created.some((table) => makes(text, table)) || statements.some((statement) => text.includes(statement))) {
    throw said(`${file} already has some of what the database lacks. Bring the database up to it (reylo migrate new, then reylo migrate dev), then generate again.`);
  }
  return { path, code: statements.length ? added(before, statements, target, users) : "", overwrite: true };
}

/** The statements that would bring the database up to the auth config and its plugins, and the tables they create. */
export async function lacking(auth: BetterAuthOptions, target: Target, db: Handle): Promise<{ statements: string[]; created: string[] }> {
  const kysely = new Kysely<any>({ dialect: dialectOn(target, db) });
  const { compileMigrations, toBeCreated } = await getMigrations({ ...auth, database: { db: kysely, type: target.type } });
  const statements = (await compileMigrations()).replace(/;$/, "").split(";\n\n").filter(Boolean).map(lines);
  // A foreign key a plugin declares with no index: deleting a user would read the whole table, and `reylo migrate new` refuses it. Named as Better Auth names its own.
  for (const { table, fields } of toBeCreated) {
    for (const [column, field] of Object.entries(fields)) {
      if (!field.references || field.index || field.unique) continue;
      const { sql } = kysely.schema.createIndex(`${table.split(".").at(-1)}_${column}_idx`).on(table).column(column).compile();
      if (!statements.some((s) => s.startsWith("create ") && s.endsWith(sql.slice(sql.indexOf(" on "))))) statements.push(sql);
    }
  }
  return { statements, created: toBeCreated.map(({ table }) => table) };
}

/** `file` with `statements` in it: before the app's own tables where they create Better Auth's users, which those refer to, and after them otherwise. */
export function added(file: string, statements: string[], { database }: Pick<Target, "database">, first: boolean): string {
  // SQL Server runs a trigger or a procedure to the end of its batch, and takes some statements only at the start of one.
  const batch = database === "sqlserver" ? "\nGO" : "";
  const bom = file.startsWith("\uFEFF") ? "\uFEFF" : "", own = file.slice(bom.length);
  const eol = own.includes("\r\n") ? "\r\n" : "\n";
  const sql = `-- Better Auth, from \`npx auth generate\`\n${statements.join(";\n\n")};`.replaceAll("\n", eol);
  if (!own.trim()) return `${bom}${sql}${eol}`;
  if (first) return `${bom}${sql}${batch.replaceAll("\n", eol)}${eol}${eol}${own.trimStart()}`;
  // A last statement may stand with no semicolon, which one after it needs.
  const ended = /(?:;|\*\/|^\s*go)\s*$/im.test(own.replace(/--.*$/gm, "")) ? "" : `${eol};`;
  return `${bom}${own.trimEnd()}${ended}${batch.replaceAll("\n", eol)}${eol}${eol}${sql}${eol}`;
}

/** Whether the file creates the table, in the schema an unqualified name means. */
const makes = (file: string, table: string) => new RegExp(String.raw`\bcreate\s+table\s+(?:if\s+not\s+exists\s+)?(?:["\`[]?(?:public|dbo)["\`\]]?\.)?["\`[]?${table}["\`\]]?\s*\(`, "i").test(file.replace(/--.*$/gm, ""));

/** An error the command prints as its message alone. */
const said = (message: string) => Object.assign(new Error(message), { stack: `Error: ${message}` });

/** A `create table` as Kysely writes it, with each column on its own line. */
function lines(statement: string): string {
  const [, head, body, tail] = /^(create table [^(]*\()([^]*)(\)[^)]*)$/.exec(statement) ?? [];
  if (!body) return statement;
  const columns = [""];
  let depth = 0;
  for (const part of body.split(/([(),])/)) {
    depth += part === "(" ? 1 : part === ")" ? -1 : 0;
    if (part === "," && !depth) columns.push("");
    else columns[columns.length - 1] += part;
  }
  return `${head}\n${columns.map((column) => `  ${column.trim()}`).join(",\n")}\n${tail}`;
}
