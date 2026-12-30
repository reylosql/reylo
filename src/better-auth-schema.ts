// The tables Better Auth needs, for `npx auth generate` (src/better-auth.ts). Better Auth writes the
// SQL itself, as it does for a database with nothing in it, so the file holds every table each time
// and Reylo Migrate finds what changed.
import { readFile } from "node:fs/promises";
import { createRequire } from "node:module";
import { isAbsolute } from "node:path";
import { pathToFileURL } from "node:url";
import type { BetterAuthOptions } from "better-auth";
import type { DBAdapterSchemaCreation } from "better-auth/adapters";
import { getMigrations } from "better-auth/db/migration";
import type { Database } from "./better-auth-sql.ts";

/** What Better Auth and Kysely, which writes its SQL, call each database. */
const TYPES = { postgres: ["postgres", "Postgres"], mysql: ["mysql", "Mysql"], sqlite: ["sqlite", "Sqlite"], sqlserver: ["mssql", "Mssql"] } as const;

export async function schemaFile(database: Database, auth: BetterAuthOptions, file = "reylo/auth.sql"): Promise<DBAdapterSchemaCreation> {
  const code = await schemaOf(database, auth);
  // No code says that the file is up to date. A relative path is under the command's own --cwd, which this is never told, so the file there can't be read.
  const same = isAbsolute(file) && (await readFile(file, "utf8").catch(() => "")) === code;
  return { path: file, code: same ? "" : code, overwrite: true };
}

export async function schemaOf(database: Database, auth: BetterAuthOptions): Promise<string> {
  const [type, prefix] = TYPES[database];
  // Kysely is Better Auth's dependency, and maybe not the app's.
  const from = createRequire(createRequire(import.meta.url).resolve("better-auth"));
  const kysely = await import(pathToFileURL(from.resolve("kysely")).href);
  const part = (name: string, ...of: unknown[]) => new kysely[prefix + name](...of);
  const dialect = { createAdapter: () => part("Adapter"), createDriver: () => new kysely.DummyDriver(), createIntrospector: (db: unknown) => part("Introspector", db), createQueryCompiler: () => part("QueryCompiler") };
  const { compileMigrations, toBeCreated } = await getMigrations({ ...auth, database: { dialect, type } as never, logger: { disabled: true } });
  const statements = (await compileMigrations()).replace(/;\s*$/, "").split(";\n\n");

  // A foreign key a plugin declares with no index: deleting a user would read the whole table, and Reylo Migrate refuses one.
  const quote = (name: string) => part("QueryCompiler").compileQuery(kysely.IdentifierNode.create(name), { queryId: "" }).sql;
  for (const { table, fields } of toBeCreated) {
    for (const [column, { references, index, unique }] of Object.entries(fields)) {
      const on = ` on ${table.split(".").map(quote).join(".")} (${quote(column)}`;
      if (references && !index && !unique && !statements.some((sql) => sql.startsWith("create ") && sql.includes(on))) statements.push(`create index ${quote(`${table.replace(".", "_")}_${column}_idx`)}${on})`);
    }
  }
  return `-- Better Auth's tables, written by \`npx auth generate\`. Run it again after changing auth.ts, and keep your own tables in another file.\n${statements.map(lines).join(";\n\n")};\n`;
}

/** A `create table`, which Kysely writes on one line, with each column on its own. */
function lines(sql: string): string {
  const head = /^create table [^(]*\(/.exec(sql)?.[0];
  if (!head) return sql;
  let depth = 0, text = "";
  for (const c of sql.slice(head.length, -1)) {
    depth += c === "(" ? 1 : c === ")" ? -1 : 0;
    text += c === "," && !depth ? ",\n " : c;
  }
  return `${head}\n  ${text}\n)`;
}
