// The module a build step writes for a statement of given types, from an analysis made by hand, so
// that a test reads or bundles the engine's own output with no database.
import { engine } from "../src/engine.ts";
import type { Codecs } from "../src/codecs.ts";
import type { Dialect } from "../src/definition.ts";
import type { EngineType, JsonSchema } from "../src/engine-type.ts";
import type { ModuleInput } from "../src/loader.ts";

export type Column = { name: string; type: EngineType; delimiter?: string; described?: string };
export type Param = { name: string; type: EngineType; nullable?: boolean; delimiter?: string; schema?: JsonSchema; cast?: string; members?: { written: string; schema?: JsonSchema }[]; bindLength?: number };
export type Case = { dialect: Dialect; columns?: Column[]; params?: Param[]; codecs?: Codecs; allowNestedArrays?: boolean; source?: string; analysis?: object; /** The parameter at each placeholder, by its index: each in turn by default. */ uses?: number[] };

const placeholder = (dialect: Dialect, i: number, { name, type }: Param) => (dialect === "postgres" ? `$${i + 1}` : dialect === "sqlserver" ? `@P${i + 1}` : dialect === "clickhouse" ? `{${name}:${(type as { label?: string }).label}}` : "?");
const delimited = (type: EngineType) => type.kind === "array" && (type.element.type as { label?: string }).label === "box";
export const columnsOf = (types: EngineType[]): Column[] => types.map((type, i) => ({ name: `c${i}`, type, ...(delimited(type) ? { delimiter: ";" } : {}) }));

/** The engine's input for a statement that selects `params` and returns `columns`. */
export function inputOf({ dialect, columns = [], params = [], codecs = {}, allowNestedArrays = false, source = "all.sql", analysis = {}, uses = params.map((_, i) => i) }: Case): ModuleInput {
  let sql = "select ";
  const marks = uses.map((at, i): [number, number] => {
    const start = (sql += i ? ", " : "").length;
    return [start, (sql += placeholder(dialect, at, params[at]!)).length];
  });
  const names = params.map((p) => p.name);
  // A `?` is bound at each of its places, and a named or numbered placeholder once.
  const order = dialect === "mysql" || dialect === "sqlite" ? uses.map((at) => names[at]!) : names;
  return {
    dialect,
    codecs,
    allowNestedArrays,
    sqlcommenter: true,
    source,
    raw: sql,
    params: names,
    marks,
    analysis: { kind: "select", params: params.map(({ bindLength, ...p }) => ({ ...p, ...(bindLength !== undefined && { bind_length: bindLength }) })), columns, cardinality: "many", readOnly: true, rewritten: { sql, order, spans: [] }, diagnostics: [], unresolved: [], ...analysis } as unknown as ModuleInput["analysis"],
  };
}

/** The module's text. */
export const codeOf = async (of: Case): Promise<string> => (await (await engine("postgres")).emit(inputOf(of))).code;

/** The pieces the module imports from reylo/module, `query` left out. */
export async function piecesOf(of: Case): Promise<string[]> {
  const imported = /^import \{ (.*) \} from "reylo\/module";$/m.exec(await codeOf(of))?.[1] ?? "";
  return imported.split(", ").filter((name) => name !== "query").sort();
}
