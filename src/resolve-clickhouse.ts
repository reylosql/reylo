// A ClickHouse query defined by hand, resolved to the data a build step's module holds: each
// parameter's type, which its placeholder names (`{id:UInt64}`), and each column's.
import { parseType, typeName } from "./clickhouse-types.ts";
import type { Inputs, QueryModule } from "./execute.ts";
import { resolved } from "./resolve.ts";
import type { Read, Statement, Write } from "./statement.ts";
import { ParameterError } from "./values.ts";
import { writeInstant } from "./writers.ts";

type Module = QueryModule<"clickhouse">;

/** The type each placeholder names, by parameter, read at the marks a build step writes. */
function typesOf(q: Module): ReadonlyMap<string, string> {
  const types = new Map<string, string>(), text = q.text ?? q.sql;
  for (const [start, end] of q.marks ?? []) {
    const [, name, type] = /^\{\s*([^:]*?)\s*:([^]*)\}$/.exec(text.slice(start, end)) ?? [];
    const parsed = type === undefined ? undefined : parseType(type);
    if (parsed === undefined) continue;
    const other = types.get(name!), written = typeName(parsed);
    // One value goes for a name, as the text of one type: under two, the server would change it for the other and say nothing.
    if (other !== undefined && other !== written) throw new ParameterError(`Parameter "${name}" is declared as ${other} and as ${written} in the statement: a ClickHouse parameter has one type.`);
    types.set(name!, written);
  }
  return types;
}

const keep: Write = (v) => v;
/** An instant names its zone; every other value is held to its type as its text is written (src/drivers-clickhouse.ts). */
const writerOf = ({ kind }: Inputs[string]): Write | undefined => (kind === "timestamptz" ? writeInstant : undefined);

/** The statement `q` defines, run on `drivers`. */
export function resolveClickhouse(q: Module, drivers: Statement<"clickhouse">["drivers"]): Statement<"clickhouse"> {
  const { columns, codecs, order = q.params } = q;
  if (order.length && q.marks === undefined) throw new TypeError("Reylo cannot bind this ClickHouse statement's parameters: each goes as its declared type's text, which Reylo reads at its placeholder, and a query defined by hand needs `marks` there, the place of each placeholder in its text, which a build step writes.");
  const types = typesOf(q);
  return {
    ...resolved(q, drivers, { writerOf, json: keep }),
    read: codecs && columns?.map(([name]): Read | undefined => {
      const codec = codecs[name];
      return codec && ((v, column) => q.codecRuntime!.decodePlan(codec, v, column, q.libraries));
    }),
    declare: order.map((name) => types.get(name)),
    columns: columns?.map(([, , type]) => type),
  };
}
