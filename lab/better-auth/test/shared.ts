// Better Auth's own adapter tests on a Reylo handle, and an empty database of a test's own.
import { authFlowTestSuite, caseInsensitiveTestSuite, joinsTestSuite, normalTestSuite, numberIdTestSuite, testAdapter, transactionsTestSuite, uuidTestSuite } from "@better-auth/test-utils/adapter";
import type { BetterAuthOptions } from "better-auth";
import { defineQuery } from "reylo";
import { reyloAdapter, type Handle } from "reylo/better-auth";
import { schemaOf as sqlOf } from "../../../src/better-auth-schema.ts";

const PG = process.env.REYLO_TEST_PG!, MYSQL = process.env.REYLO_TEST_MYSQL!, SQLSERVER = process.env.REYLO_TEST_SQLSERVER!;
for (const name of ["REYLO_TEST_PG", "REYLO_TEST_MYSQL", "REYLO_TEST_SQLSERVER"]) if (!process.env[name]) throw new Error(`${name} names no server (AGENTS.md, "Test databases")`);

let made = 0;
/** A database of its own each time: a pool's end() answers before its sockets close, and dropping the database they are on is an error to them. */
export async function pgDatabase(prefix: string): Promise<string> {
  const name = `${prefix}_${++made}`;
  const c = new (await import("pg")).default.Client(PG);
  await c.connect();
  // Not with (force): a pool's end() returns before the server has seen its connections close, and ends one of them
  // with an error nothing listens for. Postgres waits for them itself, five seconds at most.
  await c.query(`drop database if exists ${name}`);
  await c.query(`create database ${name}`);
  await c.end();
  return PG.replace(/[^/]*$/, name);
}

export async function mysqlDatabase(name: string): Promise<string> {
  const c = await (await import("mysql2/promise")).createConnection(MYSQL);
  await c.query(`drop database if exists ${name}`);
  await c.query(`create database ${name}`);
  await c.end();
  return `${MYSQL}/${name}`;
}

export async function sqlserverPool(name: string) {
  const { ConnectionPool } = (await import("mssql")).default;
  const { hostname: server, port, username: user, password } = new URL(SQLSERVER);
  const connect = (database: string) => new ConnectionPool({ server, port: +port, user, password: decodeURIComponent(password), database, options: { encrypt: true, trustServerCertificate: true } }).connect();
  const master = await connect("master");
  await master.batch(`if db_id('${name}') is not null begin alter database ${name} set single_user with rollback immediate; drop database ${name} end`);
  await master.batch(`create database ${name} collate Latin1_General_100_CS_AS_SC_UTF8`);
  await master.close();
  return connect(name);
}

/** The database a handle runs on, and whether a transaction can stay open. */
export const about = (db: Handle) => {
  const { driver, begin } = (db as any)["~kind"];
  return { database: driver.dialect as "postgres" | "mysql" | "sqlite" | "sqlserver", transacts: !!begin };
};

/** What `npx auth generate` writes for `db`. */
export const schemaOf = (auth: BetterAuthOptions, db: Handle) => sqlOf(about(db).database, auth);

/** `open` gives an empty database, each time it is called. */
export async function suites(name: string, open: () => Promise<Handle> | Handle, onFinish?: () => unknown) {
  let db = await open();
  const { execute } = await testAdapter({
    adapter: () => reyloAdapter(db, { debugLogs: { isRunningAdapterTests: true } }),
    prefixTests: name,
    async runMigrations(options) {
      db = await open();
      const { database } = about(db);
      for (const sql of (await schemaOf(options, db)).split(";\n\n")) await db.run(defineQuery({ dialect: database, sql, params: [], cardinality: "none" } as any));
    },
    // MySQL's default collation takes an upper case letter for a lower case one, so Better Auth's own tests of its adapter leave this one out there too.
    tests: [normalTestSuite(), transactionsTestSuite(), authFlowTestSuite(), numberIdTestSuite(), joinsTestSuite(), uuidTestSuite(), caseInsensitiveTestSuite(about(db).database === "mysql" ? { disableTests: { "findOne - eq with mode sensitive (default) should not match different case": true } } : {})],
    onFinish: async () => void (await onFinish?.()),
  });
  execute();
}
