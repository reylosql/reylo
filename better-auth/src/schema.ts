// What `npx auth generate` adds to schema.sql: each of Better Auth's tables the file doesn't make, and
// the columns the ones it makes lack in the database, which Better Auth finds by reading it. The file
// is searched for what it makes and never rewritten: what it holds is the app's, and stays as it is.
// Where it and the database disagree about a table, neither says what is missing, so that is refused.
import type { BetterAuthOptions } from "better-auth";
import { getMssqlSchema, getPostgresSchema } from "@better-auth/kysely-adapter";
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

  const dialect = dialectOn(target, db), kysely = new Kysely<any>({ dialect }), { database } = target;
  // One after the other, since a client may hold one connection.
  const every = await changes({ ...auth, logger: { disabled: true } }, target, { ...dialect, createDriver: () => new DummyDriver() });
  const now = await changes(auth, target, dialect);
  const schema = database === "postgres" ? await getPostgresSchema(kysely) : database === "sqlserver" ? await getMssqlSchema(kysely) : "main";
  const there = (await kysely.introspection.getTables()).filter((table) => !table.schema || database === "mysql" || table.schema === schema).map(({ name }) => name);
  const other = there.find((name) => !every.tables.has(name));
  if (!bytes && other) throw said(`${file} does not exist, and the database has tables of its own, such as ${other}. Write the file from the database first (reylo migrate init), or make it, empty, to have Better Auth's tables alone in it.`);
  for (const table of now.created) {
    const cased = database !== "postgres" && there.find((name) => name !== table && name.toLowerCase() === table.toLowerCase());
    if (cased) throw said(`The database has the table ${cased}, where Better Auth looks for ${table}. Name it to Better Auth as the database does: modelName: "${cased}".`);
  }

  const statements = bare(before, database).split(/;|^\s*go\s*$/im), made = new Set<string>();
  for (const [table, columns] of every.tables) {
    if (table.includes(".")) throw said(`Better Auth looks for a table by its name alone, so it can't find ${table} in the database to tell what it lacks. Keep its tables in the database's default schema, or write them to ${file} by hand.`);
    const own = statements.filter((sql) => names(sql, table, schema, database));
    if (!own.some((sql) => /^\s*create\b/i.test(sql))) continue;
    made.add(table);
    const declared = own.flatMap(declarations), missing = now.created.has(table) ? undefined : (now.tables.get(table) ?? []);
    for (const column of ["id", ...columns]) {
      const inFile = declared.some((sql) => new RegExp(`^${name(column, database)}(?!\\w)`).test(sql)), inDatabase = !!missing && !missing.includes(column);
      if (inFile && !inDatabase) throw said(`${file} has ${table}.${column}, which the database lacks. Bring the database up to it (reylo migrate new, then reylo migrate dev), then generate again.`);
      if (inDatabase && !inFile) throw said(`The database has ${table}.${column}, which ${file} lacks. Bring the two together (reylo migrate dev puts the database back to its migrations), then generate again.`);
    }
  }

  const tables = every.statements.filter(({ table }) => !made.has(table)).map(({ sql }) => sql);
  // An index already in the file waits for the database to have it.
  const rest = now.statements.filter(({ sql, table }) => made.has(table) && !before.replaceAll("\r\n", "\n").includes(sql)).map(({ sql }) => sql);
  // The app's tables refer to Better Auth's users, so those go before them, and what adds to the file's own tables after.
  const first = !made.has(auth.user?.modelName ?? "user");
  const code = added(first ? added(before, tables, target, true) : before, first ? rest : [...tables, ...rest], target, false);
  return { path, code: code === before ? "" : code, overwrite: true };
}

type Change = { readonly sql: string; readonly table: string };

/** The statements that would bring the dialect's database up to the auth config and its plugins, each with its table; the columns they add, by table; and the tables they create. */
async function changes(auth: BetterAuthOptions, { type }: Target, dialect: Dialect): Promise<{ statements: Change[]; tables: Map<string, string[]>; created: Set<string> }> {
  const kysely = new Kysely<any>({ dialect });
  // It refuses a change that would fill a populated table with values nobody chose.
  const { compileMigrations, toBeCreated, toBeAdded, schemaProblems } = await getMigrations({ ...auth, database: { db: kysely, type } });
  for (const problem of schemaProblems) console.warn(problem);
  const all = (await compileMigrations()).replace(/;$/, "").split(";\n\n").filter(Boolean).map(lines);
  // A foreign key a plugin declares with no index: deleting a user would read the whole table, and `reylo migrate new` refuses it. Named as Better Auth names its own.
  for (const { table, fields } of [...toBeCreated, ...toBeAdded]) {
    for (const [column, field] of Object.entries(fields)) {
      if (!field.references || field.index || field.unique) continue;
      const { sql } = kysely.schema.createIndex(`${table}_${column}_idx`).on(table).column(column).compile();
      if (!all.some((s) => s.startsWith("create ") && s.endsWith(sql.slice(sql.indexOf(" on "))))) all.push(sql);
    }
  }
  const tableOf = (sql: string) => /^(?:create table|alter table|create (?:unique )?index \S+ on) (\S+)/.exec(sql)![1]!.replace(/["`[\]]/g, "");
  const tables = new Map<string, string[]>();
  for (const { table, fields } of [...toBeCreated, ...toBeAdded]) tables.set(table, [...(tables.get(table) ?? []), ...Object.keys(fields)]);
  return { statements: all.map((sql) => ({ sql, table: tableOf(sql) })), tables, created: new Set(toBeCreated.map(({ table }) => table)) };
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
  const ended = /(?:;|(?:^|\n)\s*go)$/i.test(bare(own, database).trimEnd());
  return `${file}${own.endsWith("\n") ? "" : eol}${lined(`${ended ? "" : ";\n"}${batch && "GO\n"}\n`)}${sql}${eol}`;
}

/** SQL without its comments and what its strings hold. */
const bare = (sql: string, database: Target["database"]) => sql.replace(database === "mysql" ? /'(?:[^'\\]|''|\\[^])*'|\/\*[^]*?\*\/|(?:--|#).*$/gm : /'(?:[^']|'')*'|\/\*[^]*?\*\/|--.*$/gm, (text) => (text.startsWith("'") ? "''" : ""));

/** A name as SQL writes it. Postgres takes a quoted one as it is and any other in lower case, and the other databases take both in any case. */
const name = (name: string, database: Target["database"]) => (database !== "postgres" ? String.raw`["\`[]?(?i:${name})["\`\]]?` : name === name.toLowerCase() ? String.raw`(?:"${name}"|(?i:${name}))` : `"${name}"`);

/** Whether the statement creates the table or alters it, in the database's own schema. */
function names(sql: string, table: string, schema: string, database: Target["database"]): boolean {
  const catalog = String.raw`["\`[]?[\w-]+["\`\]]?\s*\.\s*`;
  return new RegExp(String.raw`^\s*(?i:create\s+(?:(?!temp)\w+\s+)?table\s+(?:if\s+not\s+exists\s+)?|alter\s+table\s+(?:if\s+exists\s+)?(?:only\s+)?)(?:(?:${catalog})?${name(schema, database)}\s*\.\s*)?${name(table, database)}(?![\w"\`\]])(?!\s*\.)`).test(sql);
}

/** What a `create table` declares, each column and constraint, and what an `alter table` adds. */
function declarations(sql: string): string[] {
  const table = /^\s*create\b[^(]*\(/i.exec(sql);
  if (table) return items(sql, table[0].length);
  const add = /\sadd\s/i.exec(sql);
  return add ? items(sql, add.index).map((item) => item.replace(/^add\s+/i, "").replace(/^column\s+/i, "").replace(/^if\s+not\s+exists\s+/i, "")) : [];
}

/** What the commas part, from `start` to the bracket that closes the one before it, or to the end. */
function items(sql: string, start: number): string[] {
  const found = [""];
  let depth = 0;
  for (const part of sql.slice(start).split(/([(),])/)) {
    if (part === "(") depth++;
    else if (part === ")" && !depth--) break;
    if (part === "," && !depth) found.push("");
    else found[found.length - 1] += part;
  }
  return found.map((item) => item.trim());
}

/** An error the command prints as its message alone. */
const said = (message: string) => Object.assign(new Error(message), { stack: `Error: ${message}` });

/** A `create table` as Kysely writes it, with each column on its own line. */
function lines(statement: string): string {
  const head = /^create table [^(]*\(/.exec(statement)?.[0];
  return head ? `${head}\n${items(statement, head.length).map((column) => `  ${column}`).join(",\n")}\n)` : statement;
}
