// Better Auth's own adapter tests, on a Reylo handle.
import { kyselyAdapter } from "@better-auth/kysely-adapter";
import { authFlowTestSuite, caseInsensitiveTestSuite, joinsTestSuite, normalTestSuite, numberIdTestSuite, testAdapter, transactionsTestSuite, uuidTestSuite } from "@better-auth/test-utils/adapter";
import { getMigrations } from "better-auth/db/migration";
import { Kysely, type Dialect } from "kysely";
import { dialectOf, dialects, type Handle } from "../src/dialect.ts";
import { reyloAdapter } from "../src/index.ts";

const PG = process.env.TEST_PG ?? "postgres://postgres@localhost:57531/postgres";
const MYSQL = process.env.TEST_MYSQL ?? "mysql://root@127.0.0.1:57536";

/** A URL to a database of this test's own, made empty. */
export async function pgDatabase(name: string) {
  const { Client } = (await import("pg")).default;
  const c = new Client(PG);
  await c.connect();
  await c.query(`drop database if exists ${name} with (force)`);
  await c.query(`create database ${name}`);
  await c.end();
  return PG.replace(/[^/]*$/, name);
}
export async function mysqlDatabase(name: string) {
  const c = await (await import("mysql2/promise")).createConnection(MYSQL);
  await c.query(`drop database if exists ${name}`);
  await c.query(`create database ${name}`);
  await c.end();
  return `${MYSQL}/${name}`;
}

const suites = () => [normalTestSuite(), transactionsTestSuite(), authFlowTestSuite(), numberIdTestSuite(), joinsTestSuite(), uuidTestSuite(), caseInsensitiveTestSuite()];
type Setup = { name: string; tests?: ReturnType<typeof suites>; onFinish?: () => unknown };

/** `open` gives an empty database, each time it is called. */
export async function onReylo({ name, open, tests = suites(), onFinish }: Setup & { open: () => Promise<Handle> | Handle }) {
  let db = await open();
  const { execute } = await testAdapter({
    adapter: () => reyloAdapter(db, { debugLogs: { isRunningAdapterTests: true } }),
    prefixTests: name,
    async runMigrations(options) {
      db = await open();
      const { type, over } = dialects[dialectOf(db)];
      const { runMigrations } = await getMigrations(Object.assign(options, { database: { db: new Kysely<any>({ dialect: over(db) }), type } }));
      await runMigrations();
    },
    tests,
    onFinish: async () => void (await onFinish?.()),
  });
  execute();
}

/** The same tests on Better Auth's own adapter, to tell what the adapter changes. */
export async function onBetterAuth({ name, type, open, tests = suites(), onFinish }: Setup & { type: "postgres" | "mysql" | "sqlite"; open: () => Promise<Dialect> | Dialect }) {
  let db = new Kysely<any>({ dialect: await open() });
  const { execute } = await testAdapter({
    adapter: () => kyselyAdapter(db, { type, transaction: true, debugLogs: { isRunningAdapterTests: true } }),
    prefixTests: name,
    async runMigrations(options) {
      db = new Kysely<any>({ dialect: await open() });
      const { runMigrations } = await getMigrations(Object.assign(options, { database: { db, type } }));
      await runMigrations();
    },
    tests,
    onFinish: async () => void (await onFinish?.()),
  });
  execute();
}
