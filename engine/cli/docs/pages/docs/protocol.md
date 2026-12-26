# Protocol (preview)

> Reference for the reylo generate JSON-RPC 2.0 protocol, SchemaDescriptor format, and reylo analyze CLI output.

Reylo writes query analyses, database schemas, and generator requests as JSON, built on [Reylo Type Defs](https://reylo.dev/docs/typedefs).

> **Preview.** This protocol is in preview. Fields may change between releases. The request's `version` field is Reylo's package version. It doesn't promise a stable descriptor shape. Statement descriptors, value types, and slots follow [Reylo Type Defs](https://reylo.dev/docs/typedefs#specification), an internal draft.

## `reylo generate` protocol

A custom generator speaks JSON-RPC 2.0 over stdio, as NDJSON, one request per run. How a run works:

- **Working directory.** A generator configured in `.reylo.yaml` runs in the project root. One passed as `-- <command>` runs in your current directory.
- **Environment.** The generator inherits your resolved `.env` values, and `REYLO_PROJECT_ROOT`, the project root's absolute path.
- **Streams.** The generator's `stderr` goes straight to your terminal. Its `stdout` is only for one JSON-RPC response line. Non-JSON text before that line fails the run. What happens to anything after it is undefined.
- **One-shot exchange.** Reylo writes one JSON-RPC request line to `stdin`, then closes `stdin`. It reads one non-empty response line from `stdout`, closes `stdout`, and waits for exit code `0`.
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

When `scoped` is `true`, `queries` holds only the queries that matched. Leave the output for the others in place. Write your output files yourself, then print one JSON-RPC response line to `stdout`:

```json
{"jsonrpc":"2.0","id":1,"result":{"files":["src/zod.ts"],"warnings":[]}}
```

Both `files` and `warnings` are optional, and `"result": null` is valid too. A response with no `result` and no `error` object fails the run. To fail it yourself, return a JSON-RPC `error` with a `message` and an optional numeric `code`, or exit non-zero:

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

Paths in `result.files` are for display, relative to the generator's working directory. That's the project root for a configured generator, or your current directory for `-- <command>`.

### `QueryEntry` and parameter binding

Each item in `params.queries` holds the analyzed [`StatementDescriptor`](https://reylo.dev/docs/protocol#statementdescriptor), its SQL split at the placeholders, and how your driver binds them:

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

Interleave `text.strings` and `text.slots[i].token` to get `descriptor.sql`. Each slot is one use of a bare driver placeholder, never a cast or a wrapper. What `bind` and `slots` hold on each dialect:

| Dialect | `bind` | `slot.token` | Extra fields |
| --- | --- | --- | --- |
| Postgres | `{ by: "position", order }` | `"$1"`, `"$2"` | — |
| MySQL | `{ by: "position", order }` | `"?"` | `sql_mode` on `QueryEntry` when quoting flags affect the query |
| SQLite | `{ by: "position", order }` | `"?"` | — |
| SQL Server | `{ by: "name" }` | `"@p_1"` | `slot.key` holds `"p_1"` |
| ClickHouse | `{ by: "name" }` | `"{id:Int64}"` | `slot.key` holds `"id"`, `slot.native_type` holds `"Int64"` |

Each number in `bind.order` is a 0-based index into `descriptor.params`. On Postgres, a repeated `$1` takes one bind entry. On MySQL and SQLite, a repeated `?` repeats that parameter's index in `bind.order`.

## `SchemaDescriptor`

Every `reylo generate` request sends the full database schema in `params.schema`, even when `scoped` filters `queries`. Tables are sorted by `(schema, name)`. Migration history tables, such as `__reylo_migrations`, are left out.

The `default_schema` field is the connection's default namespace:

| Dialect | `default_schema` |
| --- | --- |
| Postgres | `current_schema()` (typically `"public"`) |
| MySQL | Active database name |
| SQLite | `"main"` |
| SQL Server | `schema_name()` (typically `"dbo"`) |
| ClickHouse | Active database name |

### Tables, columns, and routines

Schema objects and constraints use [`Type`](https://reylo.dev/docs/typedefs#types) in these interfaces:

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

What goes in these fields:

- **Enforced checks.** Bounds, value lists, lengths, and JSON Schemas from `CHECK` constraints become part of `column.type`.
- **Unvalidated checks.** These have `not_valid: true`, and appear only in `table.checks`. They're Postgres's `NOT VALID`, SQL Server's `is_not_trusted`, and MySQL's `NOT ENFORCED`.
- **Postgres named types.** Every named type you define is in `schema.types`, including domains your queries reference. Each domain has its resolved `base` type.
- **Dialect definitions.** The `definition` of a routine, trigger, or policy is the dialect's own SQL or a summary, not portable DDL. It's left out when it isn't available, as with an encrypted SQL Server module or a MySQL routine you lack privileges on.

### Dialect availability

The optional fields each dialect fills in:

| Dialect | `SchemaDescriptor` | `SchemaTable` | `SchemaColumn` |
| --- | --- | --- | --- |
| Postgres | `default_schema`, `schemas`, `extensions`, `types`, `routines` | `triggers`, `policies`, `rls`, `partition_of` | `declared_type`, `generated_expression`, `collation` |
| MySQL | `default_schema`, `charset`, `collation`, `routines` | `triggers`, `engine`, `collation` | `declared_type`, `generated_expression`, `collation` |
| SQLite | `default_schema` | `triggers`, `strict`, `without_rowid` | `declared_type` |
| SQL Server | `default_schema`, `schemas` | `triggers` | `declared_type`, `generated_expression`, `collation` |
| ClickHouse | `default_schema` | `engine`, `sorting_key`, `partition_key`, `primary_key_expression` | `declared_type`, `generated_expression`, `ephemeral` |

On Postgres, `extensions` leaves out `plpgsql`, and `column.collation` appears only for an explicit override. On SQLite, a generated column has its `generated` kind, but no `generated_expression`. On SQL Server, `declared_type` leaves out length and scale.

## `reylo analyze`

Running `reylo analyze` prints one [`StatementDescriptor`](https://reylo.dev/docs/protocol#statementdescriptor) per SQL statement to stdout. Pick an output format with `--format`:

| Format | Output |
| --- | --- |
| `json` (default) | Pretty JSON in a TTY with blank lines between statements, or one-line NDJSON when stdout is piped or redirected |
| `yaml` | One YAML document per statement, separated by `---` |
| `typescript` | TypeScript parameter and return types for `.run()` |

Pass `--format rust` to print the sqlx Rust module that `reylo generate:rust-sqlx` writes.

With more than one statement, `file` is the first key of each JSON or YAML object. With a single statement, `--sql`, or stdin (`-`), it's left out. Exit codes:

| Exit code | Meaning |
| --- | --- |
| `0` | Every statement is clean. Missing-index warnings on stderr still exit `0` |
| `1` | One or more statements have diagnostics, which also print to stderr as `file:line:column` |
| `2` | Database unreachable, input unreadable, or invalid CLI usage |

### `StatementDescriptor`

The full `StatementDescriptor`, [`Type`](https://reylo.dev/docs/typedefs#types), and [`Slot`](https://reylo.dev/docs/typedefs#slots) schemas are in [Reylo Type Defs](https://reylo.dev/docs/typedefs#specification). A summary of the statement's own fields:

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
- **Upper-bound effects.** Each table in `capabilities.tables` has its strongest access level. The field is `"unknown"` when a function or trigger hides which tables it uses. Boolean flags appear only when true.
- **Reads.** On Postgres, `reylo analyze` adds `reads`. It lists each read of a table in the statement's plan, with the conditions every row of that read meets. It's empty when the plan reads no table. It's absent when no plan was read, `tables` is `"unknown"`, or a foreign key's action may change rows.
- **Diagnostic spans.** Offsets in `start` and `end` count UTF-16 code units in the original SQL file. A statement that fails to parse has no `kind`, and reports the error in `diagnostics`.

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

Calling `defineGenerator()` reads the request from `stdin` and writes the response to `stdout`. It sends `console.log()` to `stderr`, so logs stay out of the response. Use `runGenerator()` to test [custom generators](https://reylo.dev/docs/codegen#custom-codegen) on in-memory streams.
