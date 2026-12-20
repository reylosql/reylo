// Helper and TypeScript types for third-party Reylo code generators (`reylo/generator`).
//
// A generator configured under `generators:` in `.reylo.yaml` or passed after `--`
// (`reylo generate [<paths>...] -- <command> [<args>...]`) is spawned by `reylo generate` and
// speaks one-shot NDJSON JSON-RPC 2.0 over stdio:
//
//   import { writeFileSync } from "node:fs";
//   import { defineGenerator } from "reylo/generator";
//
//   defineGenerator(({ schema, queries }) => {
//     writeFileSync("src/generated.ts", render(schema, queries));
//     return { files: ["src/generated.ts"] };
//   });
//
// `defineGenerator` redirects `console.log` (and other stdout-writing console methods) to stderr
// so stray logs never corrupt the JSON-RPC stream on stdout.
import { Console } from "node:console";
import { createInterface } from "node:readline";
import type { Readable, Writable } from "node:stream";
import type { Dialect, StatementDescriptor, Type } from "../spec/index.ts";
import { REYLO_VERSION } from "./version.ts";

export type * from "../spec/index.ts";
export { REYLO_VERSION };

const SEMVER = /^(\d+)\.(\d+)\.(\d+)(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$/;

function parseSemver(value: string): [number, number, number] | undefined {
  const match = SEMVER.exec(value);
  if (!match) return undefined;
  return [Number(match[1]), Number(match[2]), Number(match[3])];
}

/**
 * Checks a received Reylo package version against `expected` (defaults to the installed
 * `REYLO_VERSION`), matching `0.minor` before 1.0 and `major` from 1.0 onward. Descriptor fields
 * may still change within that range.
 */
export function isCompatibleVersion(received: string, expected: string = REYLO_VERSION): boolean {
  const got = parseSemver(received);
  const want = parseSemver(expected);
  if (!got || !want) return false;
  return want[0] === 0 ? got[0] === 0 && got[1] === want[1] : got[0] === want[0];
}

function expectedVersionRange(expected: string): string {
  const want = parseSemver(expected);
  if (!want) return expected;
  return want[0] === 0 ? `0.${want[1]}.x` : `${want[0]}.x`;
}

/** The `params` object sent in a JSON-RPC 2.0 `generate` request. */
export interface GenerateParams {
  /** Reylo package version; see {@link isCompatibleVersion} for the version check. */
  version: string;
  /** Database dialect and server version (RTD `Dialect`). */
  dialect: Dialect;
  /** Absolute path to the project root (directory of `.reylo.yaml` / `package.json`). */
  root: string;
  /** Present and true when `reylo generate` was invoked with an explicit path or glob filter. */
  scoped?: true;
  /** Database schema descriptor. */
  schema: SchemaDescriptor;
  /** Analyzed `.sql` query files, sorted deterministically by `file`. */
  queries: QueryEntry[];
}

/** One analyzed `.sql` query file passed to a generator. */
export interface QueryEntry {
  /** Path relative to `root`, with forward slashes (e.g. "src/queries/get_user.sql"). */
  file: string;
  /** Raw `.sql` file text as written on disk. */
  raw: string;
  /** Full RTD `StatementDescriptor` (same shape as `reylo analyze --format json`). */
  descriptor: StatementDescriptor;
  /** `descriptor.sql` cut at each bare driver token (never a cast or wrapper); `strings.length === slots.length + 1`, empty strings kept. */
  text: QueryText;
  /** How a database driver binds parameter values for `descriptor.sql`. */
  bind: QueryBind;
  /** MySQL only: session quoting flags required for `text.slots` to match placeholders. */
  sql_mode?: MysqlSqlMode;
}

/** `descriptor.sql` split into alternating SQL literal strings and bare driver placeholder tokens. */
export interface QueryText {
  strings: string[];
  slots: SqlSlot[];
}

/** One bare driver placeholder occurrence in `descriptor.sql`. */
export interface SqlSlot {
  /** 0-based index into `descriptor.params`. */
  index: number;
  /** Bare driver placeholder token in `descriptor.sql` (`"$1"`, `"?"`, `"@p_1"`, `"{id:Int64}"`). */
  token: string;
  /** Bind-by-name key when `bind.by === "name"` (`"p_1"` on SQL Server, `"id"` on ClickHouse). */
  key?: string;
  /** ClickHouse native parameter type inside `{name:Type}` (e.g. `"Int64"`). */
  native_type?: string;
}

/** How a database driver takes parameter values for `descriptor.sql`. */
export type QueryBind =
  | { by: "position"; order: number[] }
  | { by: "name" };

/** MySQL session quoting flags required for `text.slots` to match placeholders. */
export interface MysqlSqlMode {
  backslash_escapes: boolean;
  ansi_quotes: boolean;
}

/** The optional `result` returned from a generator handler. */
export interface GenerateResult {
  /** Paths written (relative to the generator's working directory, or absolute), printed by `reylo generate`. */
  files?: string[];
  /** Non-fatal warnings printed by `reylo generate`. */
  warnings?: string[];
}

/** Structured database schema descriptor using RTD `Type` on every column. */
export interface SchemaDescriptor {
  dialect: Dialect;
  /** Active default namespace (e.g. connection's current schema on Postgres/SQL Server, active database on MySQL/ClickHouse, `"main"` on SQLite). */
  default_schema?: string;
  /** Application schemas present in the database (Postgres, SQL Server). */
  schemas?: string[];
  /** Installed extensions, excluding `plpgsql` (Postgres). */
  extensions?: string[];
  /** Default database character set (MySQL). */
  charset?: string;
  /** Default database collation (MySQL). */
  collation?: string;
  /** Tables and views, sorted deterministically by `(schema, name)`. */
  tables: SchemaTable[];
  /** Named user-defined types (Postgres enums, domains, composites, ranges). */
  types?: SchemaNamedType[];
  /** Stored functions and procedures (Postgres, MySQL). */
  routines?: SchemaRoutine[];
}

/** Qualified table reference (e.g. Postgres `partition_of` parent relation). */
export interface TableRef {
  schema?: string;
  table: string;
}

export type TableKind = "table" | "view" | "materialized_view" | "foreign_table";

export interface SchemaTable {
  /** Namespace where the dialect has schemas (e.g. "public" on Postgres, "dbo" on SQL Server). */
  schema?: string;
  name: string;
  kind: TableKind;
  comment?: string;
  /** Columns in ordinal position order. */
  columns: SchemaColumn[];
  primary_key?: PrimaryKey;
  unique?: UniqueConstraint[];
  foreign_keys?: ForeignKey[];
  indexes?: Index[];
  /** Raw CHECK expressions (enforced type narrowings are already folded into `column.type`). */
  checks?: CheckConstraint[];
  /** Triggers attached to this table or view (Postgres, MySQL, SQLite, SQL Server). */
  triggers?: SchemaTrigger[];
  /** Row-level security policies attached to this table (Postgres). */
  policies?: SchemaPolicy[];
  /** Row-level security enabled on this table (Postgres). */
  rls?: true;
  /** Parent partitioned table when this table is a declarative partition (Postgres). */
  partition_of?: TableRef;
  /** Storage engine (MySQL e.g. `"InnoDB"`, ClickHouse e.g. `"MergeTree"`). */
  engine?: string;
  /** Table default collation (MySQL). */
  collation?: string;
  /** Created with `STRICT` (SQLite). */
  strict?: true;
  /** Created with `WITHOUT ROWID` (SQLite). */
  without_rowid?: true;
  /** `ORDER BY` sorting key expression (ClickHouse). */
  sorting_key?: string;
  /** `PARTITION BY` expression (ClickHouse). */
  partition_key?: string;
  /** Non-unique sparse `PRIMARY KEY` expression (ClickHouse). */
  primary_key_expression?: string;
}

export type GeneratedKind = "identity_always" | "identity_by_default" | "stored" | "virtual" | "auto_increment";

export interface SchemaColumn {
  name: string;
  /** Full RTD `Type`, matching `StatementDescriptor`. */
  type: Type;
  /** Catalog declared type string (e.g. `"varchar(255)"`, `"int unsigned"`). */
  declared_type?: string;
  /** Accepts NULL (matches RTD `Slot.nullable`). */
  nullable?: true;
  /** Omittable on INSERT (has DEFAULT, IDENTITY, SERIAL, AUTO_INCREMENT, or GENERATED). */
  has_default?: true;
  /** Server-rendered default expression (e.g. "now()", "gen_random_uuid()"). */
  default_sql?: string;
  /** Auto-generated or identity column kind, when applicable. */
  generated?: GeneratedKind;
  /** Server-rendered generation expression (Postgres, MySQL, SQL Server, ClickHouse). */
  generated_expression?: string;
  /** Cannot be supplied directly on INSERT/UPDATE (e.g. `GENERATED ALWAYS AS`, materialized views). */
  readonly?: true;
  /** Column collation (Postgres explicit override, MySQL, SQL Server). */
  collation?: string;
  /** Input-only `EPHEMERAL` column (ClickHouse). */
  ephemeral?: true;
  comment?: string;
}

export interface PrimaryKey {
  name?: string;
  columns: string[];
}

export interface UniqueConstraint {
  name?: string;
  columns: string[];
  /** Postgres `NULLS NOT DISTINCT`. */
  nulls_not_distinct?: true;
}

export type ForeignKeyAction = "no_action" | "restrict" | "cascade" | "set_null" | "set_default";

export interface ForeignKeyTarget {
  schema?: string;
  table: string;
  columns: string[];
}

export interface ForeignKey {
  name?: string;
  columns: string[];
  references: ForeignKeyTarget;
  on_delete?: ForeignKeyAction;
  on_update?: ForeignKeyAction;
  deferrable?: true;
}

export type IndexNulls = "first" | "last";

export interface IndexColumn {
  name?: string;
  expression?: string;
  desc?: true;
  nulls?: IndexNulls;
}

export interface Index {
  name: string;
  columns: IndexColumn[];
  unique?: true;
  /** Access method (e.g. "btree", "gin", "gist", "hash", "hnsw"). */
  method?: string;
  /** Partial index `WHERE` predicate, as rendered by the server. */
  where?: string;
}

export interface CheckConstraint {
  name?: string;
  expression: string;
  /** Postgres `NOT VALID`, SQL Server `is_not_trusted`, or MySQL `NOT ENFORCED` (not reflected in `column.type`). */
  not_valid?: true;
}

export type NamedTypeKind = "enum" | "domain" | "composite" | "range";

export interface SchemaNamedType {
  schema?: string;
  name: string;
  kind: NamedTypeKind;
  /** RTD representation (`EnumType`, `StructType`, `RangeType`, or narrowed base `Type` for domains). */
  type: Type;
  /** For `kind: "domain"`: qualified name of the ultimate base type (e.g. `"int4"`, `"text"`, `"public.vector"`). */
  base?: string;
  comment?: string;
}

export type RoutineKind = "function" | "procedure";

export interface SchemaRoutine {
  schema?: string;
  name: string;
  kind: RoutineKind;
  /** Dialect-specific routine SQL or body, omitted when unavailable. */
  definition?: string;
}

export interface SchemaPolicy {
  name: string;
  /** Summary clause including permissiveness, command, target roles, and predicates. */
  definition: string;
}

export interface SchemaTrigger {
  name: string;
  /** Dialect-specific trigger SQL or action statement, omitted when unavailable. */
  definition?: string;
}

export type GeneratorHandler = (params: GenerateParams) => void | GenerateResult | Promise<void | GenerateResult>;

interface RpcRequest {
  jsonrpc?: string;
  id?: number | string | null;
  method?: string;
  params?: unknown;
}

function writeLine(output: Writable, payload: unknown): Promise<void> {
  return new Promise((resolve, reject) => {
    output.write(`${JSON.stringify(payload)}\n`, "utf8", (err) => (err ? reject(err) : resolve()));
  });
}

/**
 * Serves one or more NDJSON JSON-RPC 2.0 `generate` requests from `input`, writing responses to
 * `output`. Useful for testing a generator handler against in-memory streams.
 */
export async function runGenerator(handler: GeneratorHandler, input: Readable, output: Writable): Promise<void> {
  const rl = createInterface({ input, crlfDelay: Infinity });
  for await (const rawLine of rl) {
    const line = rawLine.trim();
    if (!line) continue;
    let parsed: unknown;
    try {
      parsed = JSON.parse(line);
    } catch (err) {
      await writeLine(output, {
        jsonrpc: "2.0",
        id: null,
        error: { code: -32700, message: `Parse error: ${err instanceof Error ? err.message : String(err)}` },
      });
      continue;
    }
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      await writeLine(output, {
        jsonrpc: "2.0",
        id: null,
        error: { code: -32600, message: "Invalid Request: expected a JSON object" },
      });
      continue;
    }
    const request = parsed as RpcRequest;
    const id = request.id;
    if (request.jsonrpc !== "2.0") {
      await writeLine(output, {
        jsonrpc: "2.0",
        id: id ?? null,
        error: { code: -32600, message: `Invalid Request: expected jsonrpc "2.0"` },
      });
      continue;
    }
    if (request.method === "generate") {
      const params = request.params as { version?: unknown } | null | undefined;
      const version = params && typeof params === "object" && !Array.isArray(params) ? params.version : undefined;
      if (typeof version !== "string" || !isCompatibleVersion(version, REYLO_VERSION)) {
        if (id !== undefined) {
          await writeLine(output, {
            jsonrpc: "2.0",
            id,
            error: {
              code: -32602,
              message: `Unsupported generator protocol version: ${JSON.stringify(version)} (expected ${expectedVersionRange(REYLO_VERSION)}, matching reylo ${REYLO_VERSION})`,
            },
          });
        }
        continue;
      }
      try {
        const result = (await handler(request.params as GenerateParams)) ?? {};
        if (id !== undefined) {
          await writeLine(output, { jsonrpc: "2.0", id, result });
        }
      } catch (err) {
        if (id !== undefined) {
          await writeLine(output, {
            jsonrpc: "2.0",
            id,
            error: { code: -32000, message: err instanceof Error ? err.message : String(err) },
          });
        }
      }
    } else if (id !== undefined) {
      await writeLine(output, {
        jsonrpc: "2.0",
        id,
        error: { code: -32601, message: `Method not found: ${String(request.method)}` },
      });
    }
  }
}

/**
 * Registers a third-party Reylo generator on stdio.
 *
 * Redirects stdout-writing `console` methods (`log`, `info`, `debug`, `dir`, `table`, etc.) to
 * `process.stderr` so user logs never corrupt the JSON-RPC stream on `process.stdout`, then runs
 * `handler` for each incoming `generate` request until `process.stdin` closes.
 */
export async function defineGenerator(handler: GeneratorHandler): Promise<void> {
  const stderrConsole = new Console(process.stderr, process.stderr);
  const methods = [
    "log",
    "info",
    "debug",
    "dir",
    "dirxml",
    "table",
    "trace",
    "assert",
    "count",
    "countReset",
    "group",
    "groupCollapsed",
    "groupEnd",
    "time",
    "timeEnd",
    "timeLog",
  ] as const;
  for (const method of methods) {
    (console as unknown as Record<string, unknown>)[method] = stderrConsole[method].bind(stderrConsole);
  }
  await runGenerator(handler, process.stdin, process.stdout);
}
