// The module TypeScript reads for a `.sql` file, written in one place: the content mapper's
// (src/mapper-server.ts), its fallback where the build-time half cannot load (src/mapper.ts), and
// the docs site's capture (site/scripts/capture-types.ts) all write it here. The query is declared
// under its file's name, as `reylo generate:typescript` exports it, so a hover over an import
// reads `const listTodos: Query<…>` for list_todos.sql. It imports nothing, so the content mapper's
// fallback can write it where nothing else loads.

/** Names no export may take: JavaScript's reserved words, those of strict code and modules, and `reylo`, the generated module's own import of the run time. The modules' other imports are capitalized, as no export is. */
export const RESERVED = new Set(
  "break case catch class const continue debugger default delete do else enum export extends false finally for function if import in instanceof new null return super switch this throw true try typeof var void while with yield let static implements interface package private protected public await arguments eval undefined reylo".split(" "),
);

/**
 * A file's stem as an export's name: its words in camelCase. Words are ASCII letters and digits,
 * which `_`, `-`, `.` and spaces separate and a capital starts (`get_user`, `get-user` and `GetUser`
 * are each `getUser`; `HTTPStatus` is `httpStatus`), as `reylo generate:rust-sqlx` names a module
 * in snake_case (rust/reylo-build/src/generate.rs, `file_words`). A stem with any other character,
 * or whose name would start with a digit, has none.
 */
export function exportName(stem: string): string | undefined {
  if (!/^[A-Za-z0-9_\-. ]+$/.test(stem)) return undefined;
  const words = stem
    .split(/[_\-. ]+/)
    .filter(Boolean)
    .flatMap((part) => part.split(/(?<=[a-z0-9])(?=[A-Z])|(?<=[A-Z])(?=[A-Z][a-z])/))
    .map((w) => w.toLowerCase());
  const name = words.map((w, i) => (i === 0 ? w : w[0]!.toUpperCase() + w.slice(1))).join("");
  return /^[a-z]/.test(name) ? name : undefined;
}

/** The values a module declares beside its query, which the query's name cannot be. */
const DECLARED = new Set(["sql", "raw", "params"]);

/**
 * The name a `.sql` file's module declares its query under, which a hover over any import of it
 * shows: the file's stem as `reylo generate:typescript` names its export (`listTodos` for
 * list_todos.sql), else `query` where the stem has no such name, is a reserved word or is a value
 * the module declares itself.
 */
export function queryName(fileName: string): string {
  const file = fileName.slice(Math.max(fileName.lastIndexOf("/"), fileName.lastIndexOf("\\")) + 1);
  const dot = file.lastIndexOf(".");
  const name = exportName(dot > 0 ? file.slice(0, dot) : file);
  return name === undefined || RESERVED.has(name) || DECLARED.has(name) ? "query" : name;
}

/**
 * The module's import from `reylo`: `Query`, and `Cardinality`, `Json`, `JsonInput` and `NestedArray` where one of `types` names
 * it. Comments, string literal types and a key of either name are left out of the search, so that the module never
 * imports a name it does not use. Strings and comments are read in one pass, from the left, so a
 * comment's delimiter inside a quoted name (`"/*"`) starts no comment, nor a quote inside a comment
 * a string.
 */
export function reyloImport(...types: string[]): string {
  const text = types.join("\n").replace(/"(?:[^"\\]|\\.)*"|\/\*[\s\S]*?\*\//g, (m) => (m.startsWith('"') ? '""' : ""));
  const names = ["Cardinality", "Json", "JsonInput", "NestedArray"].filter((name) => new RegExp(`(?<![\\w$])${name}(?![\\w$]|\\s*\\??:)`).test(text));
  const id = text.includes("Id<") ? '\ntype Id<T, K extends string> = T & { readonly "~reylo:id"?: K };' : "";
  return `import type { ${names.map((name) => `${name}, `).join("")}Query, QueryColumns } from "reylo";${id}`;
}

/** The TypeScript libs that declare the globals `types` name, which a project's own `lib` may leave out: Temporal's, but where `ownTemporal` says the project may declare it itself, whose types would clash with the lib's, and Float16Array's. Comments and string literal types name none. */
function libReferences(ownTemporal: boolean, ...types: string[]): string[] {
  const text = types.join("\n").replace(/"(?:[^"\\]|\\.)*"|\/\*[\s\S]*?\*\//g, "");
  return [...(!ownTemporal && /\bTemporal\./.test(text) ? ["esnext.temporal"] : []), ...(/\bFloat16Array\b/.test(text) ? ["es2025.float16"] : [])].map((lib) => `/// <reference lib="${lib}" />`);
}

/**
 * A module's parameters, row and cardinality, read back from the text `queryModuleAt` writes, which
 * the docs site shows beside a statement: here beside the writer, so the two change together.
 * Undefined where the text is no such module.
 */
export function readQueryModule(text: string): { params: string; row: string; cardinality: string } | undefined {
  const params = /^export type Params = (.*);$/m.exec(text)?.[1];
  const row = /^export type Row = (.*);$/m.exec(text)?.[1];
  const cardinality = /^declare const [\w$]+: Query<[\s\S]*?, "(one|maybeOne|many|none)", "(?:postgres|mysql|sqlite|clickhouse|sqlserver)", [\s\S]*?> & QueryColumns<Row>/m.exec(text)?.[1];
  return params === undefined || row === undefined || cardinality === undefined ? undefined : { params, row, cardinality };
}

/**
 * The parameters of a statement that takes none: an object with no keys. `{}`, which TypeScript
 * reads as any value but null and undefined, would take a key meant for a parameter, which the
 * statement runs without, and a number, which `.run()` refuses. The `reylo` command's TypeScript
 * writes the same (engine/cli/src/typescript.rs, `NO_PARAMS`).
 */
export const NO_PARAMS = "Record<string, never>";

/**
 * The types of a statement nothing typed: one the database or the engine refused, or one no
 * analysis reached. Each is `any`, as TypeScript types an import it cannot resolve, so the file's
 * own error is the one the type check reports, and no read of the query's result is an error of
 * its own; it may return any number of rows.
 */
export const UNTYPED = { params: "any", row: "any", cardinality: undefined } as const;

/** A row count as the query's type names it: a literal, or `Cardinality`, any of them, where nothing typed the statement. */
export function cardinalityType(cardinality: string | undefined): string {
  return cardinality === undefined ? "Cardinality" : JSON.stringify(cardinality);
}

export type QueryModule = {
  /** The `.sql` file's path or name, whose stem names the query (`queryName`). */
  fileName: string;
  params: string;
  row: string;
  /** How many rows the statement returns, or undefined where nothing typed it (`UNTYPED`). */
  cardinality: string | undefined;
  dialect: string;
  /** The module's `QueryError`. */
  queryError: string;
  /** The error the query's `.try()` gives, where it is not the module's `QueryError`, as in a module written where nothing analyzed the file, which exports every dialect's error and declares a query on Postgres. */
  queryErrorOfQuery?: string;
  /** The query's doc comment, written (src/doc-comment.ts), or empty. */
  doc: string;
  /** The module's `sql`, `raw` and `params`; a module written where nothing analyzed the file declares none. */
  texts?: {
    /** The engine's compiled statement, or undefined where the analysis failed: then `sql` is any string. */
    sql: string | undefined;
    /** The file's text. */
    raw: string;
    /** The parameters' names in order of first use. */
    names: string[];
    /** The doc comment of the query's `sql`, the statement it sends, written (src/doc-comment.ts) and indented as a member's, or empty. */
    sqlDoc?: string;
  };
  /** The Standard Query's `columns` (src/module-types.ts). */
  columns?: string | undefined;
  /** Whether the project may declare a global `Temporal` itself (src/project.ts, `ownTemporal`). */
  ownTemporal?: boolean;
  /** Whether the statement returns its rows in a total order. */
  ordered?: boolean | undefined;
};

/**
 * The type of the query's Standard Query member, `StandardQuery`, which a `.sql` file's module and
 * `reylo generate:typescript` declare and export, or undefined where it has nothing to add: each
 * output column's name and decoder, which a driver that decodes each value once as it reads it
 * calls, typed column by column so it knows what each gives; and a total order as the literal
 * `true`, which a driver's signature can require of a query it compares results of by position. The
 * query's type names it, so a hover over the query shows these in one line, since only a driver
 * reads them.
 */
export function standardQuery(columns: string | undefined, ordered: boolean | undefined): string | undefined {
  const members = [columns === undefined ? "" : `readonly columns: ${columns}`, ordered ? "readonly ordered: true" : ""].filter(Boolean);
  return members.length ? `{ readonly query: { ${members.join("; ")} } }` : undefined;
}

/** The text of a `.sql` file's module. Every type its query's type names is exported or comes from `reylo`, so a project that emits declarations can write the type of a value that holds the query. */
export function queryModule(m: QueryModule): string {
  return queryModuleAt(m).text;
}

/** `queryModule`, with where each copy of its row type (`m.row`) starts in it: the exported `Row`'s, then the query's, which `.run()` gives. */
export function queryModuleAt(m: QueryModule): { text: string; rows: [number, number] } {
  const name = queryName(m.fileName);
  const standard = standardQuery(m.columns, m.ordered);
  // The literal types go in the Query type directly rather than through the aliases, so a hover
  // shows the row's shape (`{ id: number; ... } | null`) and not `Row | null`.
  const before = `${m.doc}declare const ${name}: Query<${m.params}, `;
  const count = cardinalityType(m.cardinality);
  const query = `${before}${m.row}, ${count}, ${JSON.stringify(m.dialect)}, ${m.queryErrorOfQuery ?? "QueryError"}>`;
  // The lines before the query's, and the query's with the lines after it.
  const libs = libReferences(m.ownTemporal === true, m.params, m.row, m.columns ?? "");
  const head = [
    ...libs,
    reyloImport(m.params, m.row, m.columns ?? "", count),
    `export type Params = ${m.params};`,
    `export type Row = ${m.row};`,
    `export type QueryError = ${m.queryError};`,
    ...(m.texts === undefined
      ? []
      : [
          `export declare const sql: ${m.texts.sql === undefined ? "string" : JSON.stringify(m.texts.sql)};`,
          `export declare const raw: ${JSON.stringify(m.texts.raw)};`,
          `export declare const params: readonly [${m.texts.names.map((n) => JSON.stringify(n)).join(", ")}];`,
          ...(standard === undefined ? [] : [`export interface StandardQuery ${standard}`]),
        ]),
  ];
  const tail = [
    // The query's columns, each as `$` and its name, for a filter or a sort (`.extend`).
    ...(m.texts === undefined
      ? [`${query} & QueryColumns<Row>;`]
      : [
          // The query's `raw` goes in by `typeof`, so a hover over the query names it. Its `sql` is a
          // string, since a query with clauses (`.extend`) sends other SQL, with the statement this
          // one sends in its doc comment.
          `${query} & QueryColumns<Row> & {`,
          `${m.texts.sqlDoc ?? ""}  readonly sql: string;`,
          `  readonly raw: typeof raw;`,
          // Every build step writes the file's path into the module, so an import's source is never
          // missing. Its text is not given: the build reads the root from the file's own project,
          // which may not be the project the type check opened.
          `  readonly source: string;`,
          ...(standard === undefined ? [] : [`  readonly "~standard": StandardQuery;`]),
          `};`,
        ]),
    `export default ${name};`,
    ``,
  ];
  const start = head.join("\n") + "\n";
  const exported = head.slice(0, libs.length + 2).join("\n").length + "\nexport type Row = ".length;
  return { text: start + tail.join("\n"), rows: [exported, start.length + before.length] };
}
