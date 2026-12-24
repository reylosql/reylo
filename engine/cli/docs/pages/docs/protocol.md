# Protocol (preview)

> Reference for the reylo generate JSON-RPC 2.0 protocol, SchemaDescriptor format, and reylo analyze CLI output.

Reylo emits query analyses, database schemas, and code-generator payloads as structured JSON built on [Reylo Type Defs](https://reylo.dev/docs/typedefs).

> **Preview.** This protocol is in preview, so payload fields may change between releases. The request's `version` field carries the Reylo package version rather than guaranteeing a stable descriptor shape. Statement descriptors, value types and slots follow [Reylo Type Defs](https://reylo.dev/docs/typedefs#specification), an internal draft.

## `reylo generate` protocol

Custom generators speak one-shot NDJSON JSON-RPC 2.0 over stdio. Each invocation follows this lifecycle:

- **Working directory.** Generators configured in `.reylo.yaml` spawn in the project root. Ad-hoc `-- <command>` generators spawn in the caller's current directory.
- **Environment.** Child processes inherit resolved `.env` values plus `REYLO_PROJECT_ROOT` set to the absolute project root.
- **Streams.** Reylo inherits `stderr` straight to the terminal and reserves `stdout` for one JSON-RPC response line. Non-JSON text before that line fails the run. Anything written to `stdout` after the response line is undefined.
- **One-shot exchange.** Reylo writes one JSON-RPC request line to `stdin` and closes `stdin` immediately. It then reads one non-empty response line from `stdout`, closes `stdout`, and waits for exit code `0`.
- **Built-in entries.** An entry whose command is `reylo generate:typescript` or `reylo generate:rust-sqlx` runs that command from the project root, with no request or response.

CLI exit codes for `reylo generate`:

| Exit code | Meaning |
| --- | --- |
| `0` | All selected generators succeeded |
| `1` | Query diagnostics, file read errors, or a generator failure |
| `2` | Config error, unknown generator name, unreachable database, or schema read error |

### Request and response

Reylo writes one NDJSON JSON-RPC 2.0 request line to `stdin`:

```jsonc
{"jsonrpc":"2.0","id":1,"method":"generate","params":{"version":"0.13.0","dialect":{"name":"postgres","version":"18.6"},"root":"/path/to/project","schema":{/* SchemaDescriptor */},"queries":[/* QueryEntry[] */]}}
```

The request's `params` payload has this shape:

```ts
export interface GenerateParams {
  version: string; // Reylo version (e.g. "0.13.0"); same 0.minor pre-1.0, same major from 1.0
  dialect: Dialect;
  root: string; // absolute path to project root
  scoped?: true; // present when positional paths or globs filtered queries to a subset
  schema: SchemaDescriptor; // always the full database schema
  queries: QueryEntry[]; // sorted deterministically by normalized file path
}
```

When `scoped` is `true`, `queries` holds only the matched subset, so generators should leave outputs for untouched queries in place. Write your output files directly, then print one JSON-RPC response line to `stdout`:

```json
{"jsonrpc":"2.0","id":1,"result":{"files":["src/zod.ts"],"warnings":[]}}
```

Both `files` and `warnings` are optional, and `"result": null` is also valid. Omitting `result` without an `error` object fails the run. To fail explicitly, return a JSON-RPC `error` with a `message` and optional numeric `code`, or exit non-zero:

```json
{"jsonrpc":"2.0","id":1,"error":{"code":1,"message":"Unsupported custom type"}}
```

The `result` payload shape:

```ts
export interface GenerateResult {
  files?: string[]; // display paths relative to the generator's working directory
  warnings?: string[]; // non-fatal warnings, printed by reylo generate
}
```

Paths in `result.files` are display paths relative to the generator's working directory. That is the project root for configured generators, or the caller's current directory for `-- <command>`.

### `QueryEntry` and parameter binding

Each item in `params.queries` pairs the analyzed [`StatementDescriptor`](https://reylo.dev/docs/protocol#statementdescriptor) with pre-split SQL tokens and driver binding metadata:

```ts
export interface QueryEntry {
  file: string; // forward-slash path relative to root, or absolute when outside root via --url
  raw: string; // raw .sql file contents as written on disk
  descriptor: StatementDescriptor; // same shape as reylo analyze --format json
  text: QueryText;
  bind: QueryBind;
  sql_mode?: MysqlSqlMode; // MySQL only, when quoting flags affect the query
}

export interface QueryText {
  strings: string[]; // strings.length === slots.length + 1; empty strings kept
  slots: SqlSlot[];
}

export interface SqlSlot {
  index: number; // 0-based index into descriptor.params
  token: string; // bare driver placeholder ("$1", "?", "@p_1", "{id:Int64}")
  key?: string; // bind-by-name key when bind.by === "name"
  native_type?: string; // ClickHouse native type inside {name:Type} (e.g. "Int64")
}

export type QueryBind =
  | { by: "position"; order: number[] }
  | { by: "name" };

export interface MysqlSqlMode {
  backslash_escapes: boolean;
  ansi_quotes: boolean;
}
```

Interleaving `text.strings` and `text.slots[i].token` reproduces `descriptor.sql`. Each slot marks a bare driver placeholder occurrence, never a cast or wrapper. How `bind` and `slots` map per dialect:

| Dialect | `bind` | `slot.token` | Extra fields |
| --- | --- | --- | --- |
| Postgres | `{ by: "position", order }` | `"$1"`, `"$2"` | — |
| MySQL | `{ by: "position", order }` | `"?"` | `sql_mode` on `QueryEntry` when quoting flags affect the query |
| SQLite | `{ by: "position", order }` | `"?"` | — |
| SQL Server | `{ by: "name" }` | `"@p_1"` | `slot.key` holds `"p_1"` |
| ClickHouse | `{ by: "name" }` | `"{id:Int64}"` | `slot.key` holds `"id"`, `slot.native_type` holds `"Int64"` |

Each number in `bind.order` is a 0-based index into `descriptor.params`. On Postgres, a repeated `$1` takes one bind entry. On MySQL and SQLite, a repeated `?` repeats that parameter's index in `bind.order`.

## `SchemaDescriptor`

Every `reylo generate` request sends the full database schema in `params.schema`, even when `scoped` filters `queries`. Tables are sorted deterministically by `(schema, name)`, and Reylo excludes migration history tables such as `__reylo_migrations`.

The `default_schema` field holds the connection's active default namespace:

| Dialect | `default_schema` |
| --- | --- |
| Postgres | `current_schema()` (typically `"public"`) |
| MySQL | Active database name |
| SQLite | `"main"` |
| SQL Server | `schema_name()` (typically `"dbo"`) |
| ClickHouse | Active database name |

### Tables, columns, and routines

Schema objects and constraints use [`Type`](https://reylo.dev/docs/typedefs#types) inside these flattened interfaces:

```ts
export interface SchemaDescriptor {
  dialect: Dialect;
  default_schema?: string;
  schemas?: string[]; // Postgres, SQL Server
  extensions?: string[]; // Postgres (excluding plpgsql)
  charset?: string; // MySQL
  collation?: string; // MySQL
  tables: SchemaTable[]; // sorted deterministically by (schema, name)
  types?: SchemaNamedType[]; // Postgres enums, domains, composites, ranges
  routines?: SchemaRoutine[]; // Postgres and MySQL stored functions and procedures
}

export interface TableRef {
  schema?: string;
  table: string;
}

export interface SchemaTable {
  schema?: string;
  name: string;
  kind: "table" | "view" | "materialized_view" | "foreign_table";
  comment?: string;
  columns: SchemaColumn[]; // in ordinal position order
  primary_key?: PrimaryKey;
  unique?: UniqueConstraint[];
  foreign_keys?: ForeignKey[];
  indexes?: Index[];
  checks?: CheckConstraint[];
  triggers?: SchemaTrigger[]; // Postgres, MySQL, SQLite, SQL Server
  policies?: SchemaPolicy[]; // Postgres RLS policies
  rls?: true; // Postgres row-level security enabled
  partition_of?: TableRef; // Postgres declarative partition parent
  engine?: string; // MySQL ("InnoDB"), ClickHouse ("MergeTree")
  collation?: string; // MySQL
  strict?: true; // SQLite STRICT
  without_rowid?: true; // SQLite WITHOUT ROWID
  sorting_key?: string; // ClickHouse ORDER BY
  partition_key?: string; // ClickHouse PARTITION BY
  primary_key_expression?: string; // ClickHouse non-unique sparse PRIMARY KEY expression
}

export interface SchemaColumn {
  name: string;
  type: Type;
  declared_type?: string; // catalog display text; SQL Server omits length/scale modifiers
  nullable?: true;
  has_default?: true; // omittable on INSERT (DEFAULT, IDENTITY, SERIAL, AUTO_INCREMENT, GENERATED)
  default_sql?: string; // server-rendered default expression
  generated?: "identity_always" | "identity_by_default" | "stored" | "virtual" | "auto_increment";
  generated_expression?: string; // Postgres, MySQL, SQL Server, ClickHouse (SQLite reports kind only)
  readonly?: true; // cannot be supplied on INSERT/UPDATE (e.g. GENERATED ALWAYS AS)
  collation?: string; // Postgres explicit override, MySQL, SQL Server
  ephemeral?: true; // ClickHouse input-only EPHEMERAL column
  comment?: string;
}

export interface PrimaryKey {
  name?: string;
  columns: string[];
}

export interface UniqueConstraint {
  name?: string;
  columns: string[];
  nulls_not_distinct?: true; // Postgres NULLS NOT DISTINCT
}

export type ForeignKeyAction = "no_action" | "restrict" | "cascade" | "set_null" | "set_default";

export interface ForeignKey {
  name?: string;
  columns: string[];
  references: { schema?: string; table: string; columns: string[] };
  on_delete?: ForeignKeyAction;
  on_update?: ForeignKeyAction;
  deferrable?: true;
}

export interface Index {
  name: string;
  columns: IndexColumn[];
  unique?: true;
  method?: string;
  where?: string;
}

export interface IndexColumn {
  name?: string;
  expression?: string;
  desc?: true;
  nulls?: "first" | "last";
}

export interface CheckConstraint {
  name?: string;
  expression: string;
  not_valid?: true; // unvalidated or unenforced check; not folded into column.type
}

export interface SchemaNamedType {
  schema?: string;
  name: string;
  kind: "enum" | "domain" | "composite" | "range";
  type: Type;
  base?: string; // for kind: "domain", qualified ultimate base type (e.g. "int4", "public.vector")
  comment?: string;
}

export type RoutineKind = "function" | "procedure";

export interface SchemaRoutine {
  schema?: string;
  name: string;
  kind: RoutineKind;
  definition?: string; // dialect-specific SQL or body; omitted when unavailable
}

export interface SchemaPolicy {
  name: string;
  definition: string; // summary clause with permissiveness, command, target roles, and predicates
}

export interface SchemaTrigger {
  name: string;
  definition?: string; // dialect-specific trigger SQL or action statement; omitted when unavailable
}
```

How constraints, named types, and definitions are populated:

- **Enforced checks.** Bounds and value lists from `CHECK` constraints fold into `column.type`. Length and JSON Schema `CHECK` rules fold in as well.
- **Unvalidated checks.** Unenforced checks carry `not_valid: true` and stay in `table.checks` only. That covers Postgres `NOT VALID`, SQL Server `is_not_trusted`, and MySQL `NOT ENFORCED`.
- **Postgres named types.** All user-defined named types appear in `schema.types`, including domains referenced by analyzed queries. Each domain carries its resolved `base` type.
- **Dialect definitions.** Text in `definition` on routines, triggers, and policies is dialect-specific SQL or summary text rather than portable DDL. It is omitted when unavailable, such as encrypted SQL Server modules or unprivileged MySQL routines.

### Dialect availability

Optional top-level schema fields populated per dialect:

| Dialect | `SchemaDescriptor` | `SchemaTable` | `SchemaColumn` |
| --- | --- | --- | --- |
| Postgres | `default_schema`, `schemas`, `extensions`, `types`, `routines` | `triggers`, `policies`, `rls`, `partition_of` | `declared_type`, `generated_expression`, `collation` |
| MySQL | `default_schema`, `charset`, `collation`, `routines` | `triggers`, `engine`, `collation` | `declared_type`, `generated_expression`, `collation` |
| SQLite | `default_schema` | `triggers`, `strict`, `without_rowid` | `declared_type` |
| SQL Server | `default_schema`, `schemas` | `triggers` | `declared_type`, `generated_expression`, `collation` |
| ClickHouse | `default_schema` | `engine`, `sorting_key`, `partition_key`, `primary_key_expression` | `declared_type`, `generated_expression`, `ephemeral` |

On Postgres, `extensions` excludes `plpgsql`, and `column.collation` appears only for an explicit override. On SQLite, generated columns report `generated` kind only without `generated_expression`. On SQL Server, `declared_type` omits length and scale modifiers.

## `reylo analyze`

Running `reylo analyze` prints one [`StatementDescriptor`](https://reylo.dev/docs/protocol#statementdescriptor) per SQL statement to stdout. Pick an output format with `--format`:

| Format | Output |
| --- | --- |
| `json` (default) | Pretty JSON in a TTY with blank lines between statements, or one-line NDJSON when stdout is piped or redirected |
| `yaml` | One YAML document per statement, separated by `---` |
| `typescript` | TypeScript parameter and return types for `.run()` |

Pass `--format rust` to print the sqlx Rust module that `reylo generate:rust-sqlx` writes.

When analyzing more than one statement, Reylo inserts `file` as the first key of each JSON or YAML object. Single-statement runs, `--sql`, and stdin `-` omit `file`. Exit codes and stream behavior:

| Exit code | Meaning |
| --- | --- |
| `0` | Every statement analyzed cleanly; missing-index warnings on stderr still exit `0` |
| `1` | One or more statements reported diagnostics; diagnostics also print to stderr as `file:line:column` |
| `2` | Database unreachable, input unreadable, or invalid CLI usage |

### `StatementDescriptor`

The full `StatementDescriptor`, [`Type`](https://reylo.dev/docs/typedefs#types), and [`Slot`](https://reylo.dev/docs/typedefs#slots) schemas live in [Reylo Type Defs](https://reylo.dev/docs/typedefs#specification). Summary of the statement envelope:

```ts
export interface StatementDescriptor {
  $schema: "https://reylo.dev/typedefs/preview.json";
  dialect: Dialect;
  sql: string; // rewritten with native placeholders ($1, ?, @p_1, {name:Type})
  binds?: string[]; // parameter names in `?` text order when placeholder order differs from params
  kind?: "select" | "insert" | "update" | "delete" | "merge" | "other"; // absent if statement does not parse
  comment?: string; // leading SQL doc comments
  params: Param[];
  result: TableType;
  capabilities?: Capabilities;
  diagnostics: Diagnostic[];
}

export interface Dialect {
  name: string; // "postgres" | "mysql" | "sqlite" | "clickhouse" | "sqlserver"
  version: string;
}

export interface Param extends Slot {
  name: string;
  optional?: true;
  comment?: string;
}

export interface TableType {
  kind: "table";
  cardinality: "one" | "at_most_one" | "many" | "none";
  columns: Field[];
  unique?: string[][]; // only when cardinality === "many"
  order?: SortKey[]; // only when cardinality === "many"
}

export interface Field extends Slot {
  name: string;
  optional?: true;
  default?: string;
  comment?: string;
  title?: string;
}

export interface SortKey {
  column: string;
  desc?: true;
  nulls: "first" | "last";
}
```

A single-statement JSON descriptor from Postgres:

```json
{
  "$schema": "https://reylo.dev/typedefs/preview.json",
  "dialect": { "name": "postgres", "version": "18.7" },
  "sql": "select id, email from users where id = $1\n",
  "kind": "select",
  "params": [
    { "name": "id", "type": { "kind": "integer", "bits": 64, "label": "int8" } }
  ],
  "result": {
    "kind": "table",
    "cardinality": "at_most_one",
    "columns": [
      {
        "name": "id",
        "type": { "kind": "integer", "bits": 64, "label": "int8" }
      },
      {
        "name": "email",
        "type": {
          "kind": "string",
          "code_points": [[1, 1114111]],
          "label": "text"
        },
        "nullable": true
      }
    ]
  },
  "capabilities": {
    "tables": { "public.users": "read" },
    "reads": [
      {
        "table": "public.users",
        "conditions": [
          { "sql": "id = :id", "column": "id", "op": "=", "param": "id" }
        ]
      }
    ]
  },
  "diagnostics": []
}
```

### Capabilities and diagnostics

Both `capabilities` and `diagnostics` follow these TypeScript interfaces:

```ts
export interface Capabilities {
  tables: Record<string, "read" | "readlock" | "write"> | "unknown";
  ddl?: true;
  transaction?: true;
  session?: true;
  external?: true;
  reads?: { table: string; conditions: Condition[] }[]; // Postgres, from `reylo analyze`
}

export interface Condition {
  sql: string;     // e.g. "org_id = :org_id"
  column?: string; // the table's column it compares
  op?: string;     // e.g. "=", ">", "IS NULL", with column on its left
  param?: string;  // the parameter it's compared with
  value?: string;  // or anything else, e.g. "now()"
}

export interface Diagnostic {
  message: string;
  start: number; // UTF-16 code-unit offset into the written SQL
  end: number;   // UTF-16 code-unit offset into the written SQL
  code?: string; // database error code (e.g. Postgres "42703", MySQL "1054")
}
```

Rules for `result`, `capabilities`, and `diagnostics`:

- **Keys and sort order.** Both `result.unique` and `result.order` appear only when `result.cardinality` is `"many"`.
- **Upper-bound effects.** Each table in `capabilities.tables` maps to its strongest access level. The `tables` field becomes `"unknown"` when a function or trigger hides table access. Boolean flags appear only when true. On Postgres, `reylo analyze` adds `reads`, each read of a table in the statement's plan with conditions every row it reads meets. It is empty when the plan reads no table, and absent when no plan was read, `tables` is `"unknown"`, or a foreign key's action may change rows.
- **Diagnostic spans.** Offsets in `start` and `end` count UTF-16 code units in the original SQL file. A statement that fails to parse omits `kind` and reports the error in `diagnostics`.

## TypeScript helper

Import `defineGenerator()`, `runGenerator()`, and every interface above from `reylo/generator`:

```ts
import {
  defineGenerator,
  runGenerator,
  type GenerateParams,
  type QueryEntry,
  type SchemaDescriptor,
  type StatementDescriptor,
} from "reylo/generator";
```

Calling `defineGenerator()` reads the request from `stdin` and writes the response to `stdout`. It redirects `console.log()` to `stderr` so logs stay off the protocol stream. Use `runGenerator()` to test [custom generators](https://reylo.dev/docs/codegen#custom-codegen) against in-memory streams.
