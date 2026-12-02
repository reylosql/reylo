// `nub run check-versions` in site/: every Postgres and MySQL statement the docs show with its types, prepared on
// the oldest server the docs say Reylo supports, so an example written against a newer one fails here rather than for
// a reader on that version. The docs are captured on newer servers (scripts/capture-types.ts), which take syntax the
// oldest refuse, such as a subquery in FROM with no alias before Postgres 16.
//
//   REYLO_FLOOR_POSTGRES=postgres://postgres@localhost:5432/postgres REYLO_FLOOR_MYSQL=mysql://root@127.0.0.1:3306 nub run check-versions
//
// Each URL names a throwaway server: for each page (and each inference card with a schema of its own) it makes a
// database `reylo_floor_<n>`, builds the schema there, and prepares each statement as lib/sql-modules.json holds it,
// compiled as the engine reads it. A dialect whose URL is unset is skipped. A block marked `min_version="18"` shows a
// feature of that version and is skipped on an older server. A statement with no captured module is one the capture
// itself could not analyze, which it already reports, and is listed here without failing.
import path from 'node:path';
import postgres from 'postgres';
import mysql from 'mysql2/promise';
import { collectFiles, isStatement, readModules, DIALECT_NAME, SCHEMA_FILE, type Block } from '../lib/remark-mapper.ts';
import { sitePages } from '../lib/page-files.ts';

type Dialect = 'postgres' | 'mysql';
type Server = { version: string; major: number; build(db: string, schema: string): Promise<{ prepare(sql: string): Promise<void>; end(): Promise<void> }> };

const site = path.resolve(import.meta.dirname, '..');
const modules = readModules(site);

/** The statement as lib/sql-modules.json compiled it: the module's `sql`. */
const compiled = (dialect: Dialect, block: Block): string | undefined => {
  const module = modules[dialect]?.[block.name!]?.[block.hash];
  const m = module && /export declare const sql: ("(?:[^"\\]|\\.)*");/.exec(module);
  return m ? (JSON.parse(m[1]!) as string) : undefined;
};

const minVersion = (block: Block) => Number(/(?:^|\s)min_version="(\d+)"/.exec(block.node.meta ?? '')?.[1] ?? 0);

async function postgresServer(url: string): Promise<Server> {
  const admin = postgres(url, { max: 1, onnotice: () => {} });
  const [{ server_version_num }] = await admin`show server_version_num`;
  const [{ server_version }] = await admin`show server_version`;
  return {
    version: String(server_version).split(' ')[0]!,
    major: Math.floor(Number(server_version_num) / 10000),
    async build(db, schema) {
      await admin.unsafe(`drop database if exists ${db} with (force)`);
      await admin.unsafe(`create database ${db}`);
      const u = new URL(url);
      u.pathname = `/${db}`;
      const sql = postgres(u.href, { max: 1, onnotice: () => {} });
      await sql.unsafe(schema).simple();
      return {
        // PREPARE over the simple protocol: the server parses and analyzes the statement, inferring each
        // parameter's type, as it does for the engine's describe, and runs nothing.
        prepare: async (text) => void (await sql.unsafe(`prepare floor_statement as ${text}; deallocate floor_statement`).simple()),
        end: () => sql.end(),
      };
    },
  };
}

async function mysqlServer(url: string): Promise<Server> {
  const admin = await mysql.createConnection({ uri: url, multipleStatements: true });
  const [[row]] = (await admin.query('select version() as v')) as unknown as [[{ v: string }]];
  return {
    version: row.v.split('-')[0]!,
    major: Number(row.v.split('.')[0]),
    async build(db, schema) {
      await admin.query(`drop database if exists ${db}; create database ${db}`);
      const conn = await mysql.createConnection({ uri: url, database: db, multipleStatements: true });
      await conn.query(schema);
      return {
        prepare: async (text) => void (await conn.prepare(text)).close(),
        end: () => conn.end(),
      };
    },
  };
}

const urls: Record<Dialect, string | undefined> = { postgres: process.env.REYLO_FLOOR_POSTGRES, mysql: process.env.REYLO_FLOOR_MYSQL };
const failures: string[] = [];
let uncaptured = 0;
let databases = 0;

for (const dialect of ['postgres', 'mysql'] as const) {
  const url = urls[dialect];
  if (!url) {
    console.log(`${DIALECT_NAME[dialect]}: skipped, REYLO_FLOOR_${dialect.toUpperCase()} is unset`);
    continue;
  }
  const server = dialect === 'postgres' ? await postgresServer(url) : await mysqlServer(url);
  let checked = 0;
  let newer = 0;
  for (const page of sitePages(site)) {
    const blocks = collectFiles(page, site);
    const statements = blocks.filter((b) => isStatement(b) && b.dialect === dialect);
    if (!statements.length) continue;
    const pageSchema = blocks.filter((b) => b.name === SCHEMA_FILE && b.dialect === dialect).map((b) => b.node.value).join('\n\n');
    const shown = path.relative(site, page[0]!);
    // One database per schema: the page's, then each card's own.
    const sessions = new Map<string, Awaited<ReturnType<Server['build']>> | Error>();
    const session = async (schema: string) => {
      if (!sessions.has(schema)) sessions.set(schema, await server.build(`reylo_floor_${databases++}`, schema).catch((e: Error) => e));
      return sessions.get(schema)!;
    };
    for (const block of statements) {
      const where = `${block.file ?? shown}:${block.line} ${DIALECT_NAME[dialect]} ${block.name}`;
      const text = compiled(dialect, block);
      if (text === undefined) {
        uncaptured++;
        continue;
      }
      if (minVersion(block) > server.major) {
        newer++;
        continue;
      }
      const s = await session(block.schema ?? pageSchema);
      if (s instanceof Error) {
        failures.push(`${where}: its schema fails on ${DIALECT_NAME[dialect]} ${server.version}: ${s.message}`);
        continue;
      }
      checked++;
      try {
        await s.prepare(text);
      } catch (e) {
        failures.push(`${where}: ${(e as Error).message}`);
      }
    }
    for (const s of sessions.values()) if (!(s instanceof Error)) await s.end();
  }
  console.log(`${DIALECT_NAME[dialect]} ${server.version}: ${checked} statements prepared${newer ? `, ${newer} marked for a newer version skipped` : ''}`);
}

if (uncaptured) console.log(`${uncaptured} statements the capture could not analyze, and reports itself, not checked`);
if (failures.length) {
  console.error(`\n${failures.length === 1 ? '1 statement fails' : `${failures.length} statements fail`} on the oldest supported version. Rewrite each to run there, or mark a block that shows a newer version's feature min_version="<major>":\n${failures.map((f) => `  ${f}`).join('\n')}`);
  process.exit(1);
}
process.exit(0);
