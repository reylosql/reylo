// What `npx auth generate` adds to schema.sql: each of Better Auth's tables the file doesn't make, and
// what the ones it makes lack in the database, which Better Auth finds by reading it. The file is
// searched for the tables it makes and never rewritten: what it holds is the app's, and stays as it is.
import type { BetterAuthOptions } from "better-auth";
import { getMigrations } from "better-auth/db/migration";
import { DummyDriver, Kysely, type Dialect } from "kysely";
import { dialectOn, type Handle, type Target } from "./dialect.ts";

/** The file with what it lacks added, or no code where it lacks nothing. */
export async function schemaFile(file: string, auth: BetterAuthOptions, target: Target, db: Handle) {
  // Asked of the runtime, since a bundler for an edge runtime refuses to see them imported.
  const { readFile } = process.getBuiltinModule("node:fs/promises"), { resolve } = process.getBuiltinModule("node:path");
  // The generator writes a relative path under its own --cwd, which this is never told, and only what replaces a file to an absolute one. So the file read here is the one written.
  const path = resolve(file);
  const bytes = await readFile(path).catch((error) => {
    if (error.code !== "ENOENT") throw error;
    return undefined;
  });
  let before = "";
  try {
    before = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes);
  } catch {
    throw said(`${file} is not UTF-8, and would not be written back as it is: save it as UTF-8, then generate again.`);
  }

  const dialect = dialectOn(target, db);
  const [every, now] = await Promise.all([changes({ ...auth, logger: { disabled: true } }, target, { ...dialect, createDriver: () => new DummyDriver() }), changes(auth, target, dialect)]);
  if (!bytes) {
    const others = (await new Kysely<any>({ dialect }).introspection.getTables()).filter(({ name }) => !every.created.has(name));
    if (others.length) throw said(`${file} does not exist, and the database has tables of its own, such as ${others[0]!.name}. Write the file from the database first (reylo migrate init), or name it: reyloAdapter(db, { schema: "…" }).`);
  }
  const text = before.replaceAll("\r\n", "\n").replace(/\/\*[^]*?\*\/|--.*$/gm, "");
  // A table the database has is the file's in whichever schema the file puts it.
  const made = new Set([...every.created].filter((table) => makes(text, table, !now.created.has(table))));
  const behind = [...made].find((table) => now.created.has(table)) ?? now.statements.find(({ sql, table }) => made.has(table) && text.includes(sql))?.table;
  if (behind?.includes(".")) throw said(`Better Auth can't read ${behind} back from the database, where it looks for a table by its name alone. Add what a plugin needs of it to ${file} by hand.`);
  if (behind) throw said(`${file} has more of ${behind} than the database does. Bring the database up to it (reylo migrate new, then reylo migrate dev), then generate again.`);

  const tables = every.statements.filter(({ table }) => !made.has(table)).map(({ sql }) => sql);
  const rest = now.statements.filter(({ table }) => made.has(table)).map(({ sql }) => sql);
  // The app's tables refer to Better Auth's users, so those go before them, and what adds to the file's own tables after.
  const first = !made.has(auth.user?.modelName ?? "user");
  const code = added(first ? added(before, tables, target, true) : before, first ? rest : [...tables, ...rest], target, false);
  return { path, code: code === before ? "" : code, overwrite: true };
}

type Change = { readonly sql: string; readonly table: string };

/** The statements that would bring the dialect's database up to the auth config and its plugins, each with its table, and the tables they create. */
async function changes(auth: BetterAuthOptions, { type }: Target, dialect: Dialect): Promise<{ statements: Change[]; created: Set<string> }> {
  const kysely = new Kysely<any>({ dialect });
  const { compileMigrations, toBeCreated, toBeAdded, unsafeChanges, schemaProblems } = await getMigrations({ ...auth, database: { db: kysely, type } }, { throwOnUnsafe: false });
  for (const problem of [...unsafeChanges, ...schemaProblems]) console.warn(problem);
  const all = (await compileMigrations()).replace(/;$/, "").split(";\n\n").filter(Boolean).map(lines);
  // A foreign key a plugin declares with no index: deleting a user would read the whole table, and `reylo migrate new` refuses it. Named as Better Auth names its own.
  for (const { table, fields } of [...toBeCreated, ...toBeAdded]) {
    for (const [column, field] of Object.entries(fields)) {
      if (!field.references || field.index || field.unique) continue;
      const { sql } = kysely.schema.createIndex(`${table.split(".").at(-1)}_${column}_idx`).on(table).column(column).compile();
      if (!all.some((s) => s.startsWith("create ") && s.endsWith(sql.slice(sql.indexOf(" on "))))) all.push(sql);
    }
  }
  const tableOf = (sql: string) => /^(?:create table|alter table|create (?:unique )?index \S+ on) (\S+)/.exec(sql)![1]!.replace(/["`[\]]/g, "");
  return { statements: all.map((sql) => ({ sql, table: tableOf(sql) })), created: new Set(toBeCreated.map(({ table }) => table)) };
}

/** What would bring the database up to the auth config. */
export const lacking = async (auth: BetterAuthOptions, target: Target, db: Handle): Promise<string[]> => (await changes(auth, target, dialectOn(target, db))).statements.map(({ sql }) => sql);

/** `file` with `statements` before it or after it. */
export function added(file: string, statements: string[], { database }: Pick<Target, "database">, first: boolean): string {
  if (!statements.length) return file;
  const bom = file.startsWith("\uFEFF") ? "\uFEFF" : "", own = file.slice(bom.length), eol = own.includes("\r\n") ? "\r\n" : "\n";
  // SQL Server runs a trigger or a procedure to the end of its batch, takes some statements only at the start of one, and knows a column only in the batches after the one that adds it.
  const batch = database === "sqlserver" ? "\nGO" : "", next = statements.some((sql) => sql.startsWith("alter ")) ? batch : "";
  const lined = (text: string) => text.replaceAll("\n", eol);
  const sql = lined(`-- Better Auth, from \`npx auth generate\`\n${statements.join(`;${next}\n\n`)};`);
  if (!own.trim()) return `${file}${sql}${eol}`;
  if (first) return `${bom}${sql}${lined(`${batch}\n\n`)}${own}`;
  // A last statement may stand with no semicolon, which one after it needs.
  const ended = /(?:;|(?:^|\n)\s*go)$/i.test(own.replace(/\/\*[^]*?\*\/|--.*$/gm, "").trimEnd());
  return `${file}${own.endsWith("\n") ? "" : eol}${lined(`${ended ? "" : ";\n"}${batch && "GO\n"}\n`)}${sql}${eol}`;
}

/** Whether the SQL creates the table, in the schema an unqualified name means or in any. An unquoted name is one in any case. */
function makes(sql: string, table: string, anywhere: boolean): boolean {
  const name = (name: string) => String.raw`(?:["\`[]${name}["\`\]]|(?i:${name}))`;
  const [own, schema] = table.split(".").reverse() as [string, string?];
  const within = schema ? String.raw`${name(schema)}\s*\.\s*` : String.raw`(?:${anywhere ? String.raw`["\`[]?\w+["\`\]]?` : name("(?:public|dbo)")}\s*\.\s*)?`;
  return new RegExp(String.raw`\b(?i:create\s+(?:\w+\s+)?table\s+(?:if\s+not\s+exists\s+)?)${within}${name(own)}\s*\(`).test(sql);
}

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
