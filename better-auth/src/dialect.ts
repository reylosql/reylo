// Kysely's dialects over a Reylo handle: Kysely writes each of Better Auth's statements, and the
// handle runs it on whichever driver it has.
import { AliasNode, IdentifierNode, MssqlAdapter, MssqlIntrospector, MssqlQueryCompiler, MysqlAdapter, MysqlIntrospector, MysqlQueryCompiler, PostgresAdapter, PostgresIntrospector, PostgresQueryCompiler, RawNode, SelectionNode, SelectQueryNode, SqliteAdapter, SqliteIntrospector, SqliteQueryCompiler, type CompiledQuery, type DatabaseConnection, type Dialect, type Driver, type QueryResult } from "kysely";
import { defineQuery } from "reylo/module";
import { documents, driverZone, read, refuseZoneless, written, type Fields } from "./fields.ts";

/** What a `reylo()` returns, on any driver. */
export type Handle = { run(query: any, params?: any): any; transaction?(f: (tx: any) => any): any };
type Runner = Pick<Handle, "run">;

/** What a handle keeps for this package: its driver's adapter (reylo's src/adapter.ts). */
type On = { readonly driver: { readonly dialect: string; readonly label: string }; readonly begin?: unknown };

/** SQL Server's compiler, with its placeholders under the names Reylo binds. */
class SqlserverQueryCompiler extends MssqlQueryCompiler {
  protected override getCurrentParameterPlaceholder(): string {
    return `@p_${this.numParameters}`;
  }
}

/** Kysely gives SQLite's statements one turn each, for a connection a transaction may hold. Reylo keeps that order itself where a client needs one, and on a Worker a request that ends while it holds the turn would keep every later one waiting. */
class SqliteClientAdapter extends SqliteAdapter {
  override get supportsMultipleConnections(): boolean {
    return true;
  }
}

/** Each database by Reylo's name: Better Auth's name for it, and Kysely's parts. */
const DATABASES = {
  postgres: { type: "postgres", createAdapter: () => new PostgresAdapter(), createQueryCompiler: () => new PostgresQueryCompiler(), createIntrospector: (db) => new PostgresIntrospector(db) },
  mysql: { type: "mysql", createAdapter: () => new MysqlAdapter(), createQueryCompiler: () => new MysqlQueryCompiler(), createIntrospector: (db) => new MysqlIntrospector(db) },
  sqlite: { type: "sqlite", createAdapter: () => new SqliteClientAdapter(), createQueryCompiler: () => new SqliteQueryCompiler(), createIntrospector: (db) => new SqliteIntrospector(db) },
  sqlserver: { type: "mssql", createAdapter: () => new MssqlAdapter(), createQueryCompiler: () => new SqlserverQueryCompiler(), createIntrospector: (db) => new MssqlIntrospector(db) },
} satisfies Record<string, Omit<Dialect, "createDriver"> & { type: "postgres" | "mysql" | "sqlite" | "mssql" }>;
export type Database = keyof typeof DATABASES;

/** The database a handle runs on, and what its driver can do. */
export type Target = {
  readonly database: Database;
  readonly type: (typeof DATABASES)[Database]["type"];
  /**
   * Whether a transaction can stay open while Better Auth works: not over HTTP (D1, `neon()`), nor on a
   * SQLite client that answers at once. That one has one connection and can keep nothing waiting, so
   * what the app writes meanwhile, for any other request, would be undone with a sign-up that fails.
   */
  readonly transacts: boolean;
  /** Whether Better Auth may have run on the driver's client itself and left dates in the zone the driver writes one in. */
  readonly mysql2: boolean;
  /** The time zone of a date whose text names none, once it is known. */
  zone?: string | undefined;
};

export function targetOf(db: Handle): Target {
  const on = (db as { "~on"?: On } | undefined)?.["~on"];
  if (!on) throw new TypeError(typeof db?.run === "function" ? "This reylo is older than @reylosql/better-auth needs: install the same version of both." : "reyloAdapter() takes what reylo() returns: reyloAdapter(reylo(pool)).");
  const { driver, begin } = on, database = driver.dialect as Database;
  if (!DATABASES[database]) throw new TypeError(`Better Auth does not run on ${driver.dialect}: pass a reylo() on Postgres, MySQL, SQLite or SQL Server.`);
  return { database, type: DATABASES[database].type, transacts: !!begin, mysql2: driver.label.includes("mysql2") };
}

/** Kysely's dialect on `db`. `held` says that `db` is a transaction already, so that one opened inside it is part of it. */
export const dialectOn = (target: Target, db: Handle, fields: Fields = new Map(), held = false): Dialect => ({ ...DATABASES[target.database], createDriver: () => new ReyloDriver(target, db, fields, held) });

/** Each placeholder's place in a statement Kysely wrote, past its names and its strings, for a driver that writes the values into the text. */
const marksOf = (sql: string) => [...sql.matchAll(/'(?:[^']|'')*'|"(?:[^"]|"")*"|`(?:[^`]|``)*`|(\?|\$\d+|@p_\d+)/g)].flatMap((m) => (m[1] ? [[m.index, m.index + m[0].length] as const] : []));

const ROLLBACK = Symbol();

class Connection implements DatabaseConnection {
  /** The handle, or its transaction while one is open. */
  on: Runner;
  end?: { commit(): unknown; rollback(): unknown } | undefined;
  readonly driver: ReyloDriver;
  /** The last statement on the connection: MySQL's takes two, which another would come between. */
  last: Promise<unknown> = Promise.resolve();

  constructor(driver: ReyloDriver) {
    this.driver = driver;
    this.on = driver.db;
  }

  async executeQuery<R>(compiled: CompiledQuery): Promise<QueryResult<R>> {
    if (this.driver.target.database !== "mysql" || !(this.end || this.driver.held)) return this.#run(compiled);
    // One transaction is one connection, which each Connection on a held handle shares.
    const connection = this.driver.held ? this.driver : this, turn = connection.last.then(() => this.#run(compiled));
    connection.last = turn.catch(() => {});
    return turn;
  }

  async #run({ sql, parameters, query }: CompiledQuery): Promise<QueryResult<any>> {
    const { driver } = this, { target } = driver, { database } = target;
    const kind = query.kind, writes = kind === "InsertQueryNode" || kind === "UpdateQueryNode" || kind === "DeleteQueryNode";
    // Postgres alone tells a document from its text, which is what Better Auth writes elsewhere.
    const json = writes && database === "postgres" ? documents(query, driver.fields) : [];
    const { returning, output } = query as { returning?: unknown; output?: unknown };
    if (!writes || returning || output) {
      const rows = await driver.send(this.on, sql, parameters, writes || /^\s*(?:select|with|pragma)\b/i.test(sql) ? "many" : "none", json);
      return { rows: read(rows, query, driver.fields, target.zone) };
    }
    // Reylo answers with rows, and Better Auth counts the ones a write reached.
    if (database !== "mysql") {
      const counted = { postgres: `with "written" as (${sql} returning 1) select count(*)::int as "n" from "written"`, sqlite: `${sql} returning 1 as "n"`, sqlserver: `${sql}; select @@rowcount as "n"` }[database];
      const rows = await driver.send(this.on, counted, parameters, "many", json);
      return { rows: [], numAffectedRows: BigInt(database === "sqlite" ? rows.length : rows[0].n) };
    }
    const counted = async (on: Runner) => {
      if (kind === "UpdateQueryNode") {
        // Unless the client asks otherwise, MySQL counts the rows an update changed, and none that held the values already. So the rows it matches are counted, as they stand rather than as the transaction first saw them, and locked until it ends.
        const { table, where } = query as { table?: any; where?: any };
        const count = SelectionNode.create(AliasNode.create(RawNode.createWithSql("count(*)"), IdentifierNode.create("n")));
        const matched = new MysqlQueryCompiler().compileQuery({ ...SelectQueryNode.createFrom([table]), selections: [count], ...(where && { where }) }, { queryId: "" });
        const numAffectedRows = BigInt((await driver.send(on, `${matched.sql} for update`, matched.parameters))[0].n);
        if (numAffectedRows) await driver.send(on, sql, parameters, "none");
        return { rows: [], numAffectedRows };
      }
      await driver.send(on, sql, parameters, "none");
      const [{ n, id }] = await driver.send(on, "select row_count() as n, last_insert_id() as id");
      return { rows: [], numAffectedRows: BigInt(n), insertId: BigInt(id) };
    };
    // All on one connection, which a pool gives for a transaction alone.
    return this.end || driver.held ? counted(this.on) : driver.db.transaction!(counted);
  }

  // biome-ignore lint: Kysely asks for a generator.
  async *streamQuery(): AsyncGenerator<never> {
    throw new Error("Better Auth streams no query.");
  }
}

class ReyloDriver implements Driver {
  readonly target: Target;
  readonly db: Handle;
  readonly fields: Fields;
  readonly held: boolean;
  last: Promise<unknown> = Promise.resolve();

  constructor(target: Target, db: Handle, fields: Fields, held: boolean) {
    this.target = target;
    this.db = db;
    this.fields = fields;
    this.held = held;
  }

  /** A statement's rows, on the handle or a transaction of it. `json` holds the places of the documents among its values. */
  async send(on: Runner, sql: string, values: readonly unknown[] = [], cardinality: "many" | "none" = "many", json: readonly number[] = []): Promise<any[]> {
    const { target } = this, dialect = target.database;
    const params = values.map((_, i) => `p${i + 1}`);
    const inputs = Object.fromEntries(json.map((i) => [params[i], { type: { kind: "json" } }]));
    // Better Auth hands Postgres an array as its JSON text, which it writes for node-postgres.
    const value = (v: unknown, i: number) => (json.includes(i) && typeof v === "string" ? JSON.parse(v) : written(v, target));
    return (await on.run(defineQuery({ dialect, sql, params, inputs, cardinality, marks: marksOf(sql) } as any), Object.fromEntries(values.map((v, i) => [params[i], value(v, i)])))) ?? [];
  }

  async init() {
    const { target } = this, ask = (sql: string, values: unknown[]) => this.send(this.db, sql, values);
    if (target.zone) return;
    // Settled before the first statement, so that nothing is written and then refused.
    if (target.database === "postgres") await refuseZoneless(ask, this.fields);
    target.zone = target.mysql2 ? await driverZone(ask) : "Z";
  }

  async destroy() {}

  async acquireConnection() {
    return new Connection(this);
  }

  async releaseConnection() {}

  async beginTransaction(connection: DatabaseConnection) {
    const c = connection as Connection;
    if (this.held) return;
    await new Promise<void>((began, failed) => {
      const done: Promise<unknown> = this.db.transaction!((tx) => {
        c.on = tx;
        return new Promise((commit, undo) => {
          c.end = {
            commit: () => (commit(undefined), done),
            rollback: () => (undo(ROLLBACK), done.catch((error) => {
              if (error !== ROLLBACK) throw error;
            })),
          };
          began();
        });
      });
      done.catch(failed);
    });
  }

  commitTransaction(c: DatabaseConnection) {
    return this.#end(c as Connection, "commit");
  }

  rollbackTransaction(c: DatabaseConnection) {
    return this.#end(c as Connection, "rollback");
  }

  /** Ends the transaction, unless a commit that failed has ended it already. */
  async #end(c: Connection, how: "commit" | "rollback") {
    const { end } = c;
    c.end = undefined;
    await end?.[how]();
    c.on = this.db;
  }
}
