// A ClickHouse query defined by hand, resolved to the data a build step's module holds: each
// parameter's type, which its placeholder names (`{id:UInt64}`), and each column's.
import { parseType, typeName } from "./clickhouse-types.ts";
import type { QueryDefinition } from "./definition.ts";
import { readExactJson } from "./pieces.ts";
import { resolved, wrapped } from "./resolve.ts";
import type { Statement } from "./statement.ts";
import { ParameterError } from "./values.ts";

type Module = QueryDefinition<"clickhouse">;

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

/** The statement `q` defines. */
export function resolveClickhouse(q: Module): Statement<"clickhouse"> {
  const { columns, order = q.params } = q;
  if (order.length && q.marks === undefined) throw new TypeError("Reylo cannot bind this ClickHouse statement's parameters: each goes as its declared type's text, which Reylo reads at its placeholder, and a query defined by hand needs `marks` there, the place of each placeholder in its text, which a build step writes.");
  const types = typesOf(q);
  return {
    ...resolved(q, { writerOf: () => undefined, json: (v) => v }),
    read: columns?.map((_, i) => wrapped(q, i, undefined, readExactJson)),
    declare: order.map((name) => types.get(name)),
    columns: columns?.map(([, , type]) => type),
  };
}
