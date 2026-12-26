// Better Auth takes and gives a date as a Date, and a JSON document as its value or, for
// node-postgres, its text. Reylo takes a date's text and a document's value, on every driver. Which
// columns hold either is in Better Auth's own tables.
import type { BetterAuthOptions } from "better-auth";
import { initGetModelName } from "better-auth/adapters";
import { getAuthTables } from "better-auth/db";
import type { Target } from "./dialect.ts";

/** Each table's columns by the type Better Auth gives them, under the names the database has for both: a table in a schema it names is under its name alone and with the schema's. */
export type Fields = ReadonlyMap<string, ReadonlyMap<string, unknown>>;

export function fieldsOf(auth: BetterAuthOptions): Fields {
  const schema = getAuthTables(auth), nameOf = initGetModelName({ usePlural: false, schema });
  return new Map(Object.keys(schema).flatMap((key) => {
    const name = nameOf(key), columns = new Map(Object.entries(schema[key]!.fields).map(([name, field]) => [field.fieldName ?? name, field.type]));
    return [name.split(".").at(-1)!, name].map((name) => [name, columns] as const);
  }));
}

/** The table a statement reads or writes, past the aliases and the subquery a join puts it in. */
function tableOf(node: any): string {
  if (!node) return "";
  return node.kind === "TableNode" ? node.table.identifier.name : tableOf(node.into ?? node.table ?? node.from?.froms[0] ?? node.node);
}

/** The types Better Auth keeps in a jsonb column. */
const DOCUMENTS = new Set<unknown>(["json", "string[]", "number[]"]);

/** How many parameters an expression binds. */
const bound = (node: any): number => (!node || typeof node !== "object" ? 0 : node.kind === "ValueNode" ? +!node.immediate : node.kind === "PrimitiveValueListNode" ? node.values.length : Object.values(node).reduce<number>((n, child) => n + bound(child), 0));

/** The places among a write's parameters of the JSON documents it stores. */
export function documents(query: any, fields: Fields): number[] {
  const own = fields.get(tableOf(query)), found: number[] = [];
  let place = 0;
  const store = (column: string | undefined, value: any) => {
    if (DOCUMENTS.has(own?.get(column!)) && (value.kind === "PrimitiveValueListNode" || value.kind === "ValueNode") && !value.immediate) found.push(place);
    place += value.kind === "PrimitiveValueListNode" ? 1 : bound(value);
  };
  for (const row of query.values?.values ?? []) row.values.forEach((value: any, i: number) => store(query.columns[i].column.name, row.kind === "PrimitiveValueListNode" ? row : value));
  for (const { column, value } of query.updates ?? []) store(column.column?.name, value);
  return found;
}

type Ask = (sql: string, values: unknown[]) => Promise<Record<string, any>[]>;

/**
 * The zone mysql2 writes a Date in, by its `timezone` (the process's by default): the one Better
 * Auth's dates are in where it has run on the app's pool itself. The driver is asked for the text of a date in each month, so that a zone whose offset changes is
 * told from a fixed one.
 */
export async function driverZone(ask: Ask): Promise<string> {
  const dates = Array.from({ length: 12 }, (_, month) => new Date(Date.UTC(2026, month, 15, 12)));
  const [texts] = await ask(`select ${dates.map((_, i) => `cast(? as datetime) as d${i}`)}`, dates);
  const minutes = dates.map((date, i) => (+new Date(`${texts![`d${i}`].replace(" ", "T")}Z`) - +date) / 60_000);
  if (dates.every((date, i) => minutes[i] === -date.getTimezoneOffset())) return "local";
  const offset = minutes[0]!, size = Math.abs(offset), two = (n: number) => String(n).padStart(2, "0");
  if (minutes.some((m) => m !== offset)) throw new TypeError(`This mysql2 client writes dates in a time zone whose offset changes, and that is not the process's, so Better Auth's can't be read back: set its timezone to "Z", "local" or an offset.`);
  return offset ? `${offset < 0 ? "-" : "+"}${two(Math.floor(size / 60))}:${two(size % 60)}` : "Z";
}

/** Refuses a Postgres `timestamp` among Better Auth's dates where the process is not in UTC: node-postgres writes a Date to one in the process's zone and every other library in UTC, so a session would end hours early or late. */
export async function refuseZoneless(ask: Ask, fields: Fields): Promise<void> {
  if (![...Array(12).keys()].some((month) => new Date(2026, month).getTimezoneOffset())) return;
  const dates = [...fields].flatMap(([table, columns]) => [...columns].flatMap(([column, type]) => (type === "date" ? [[table, column] as const] : [])));
  const zoneless = await ask("select case when pg_table_is_visible(c.oid) then c.relname end as \"table\", n.nspname || '.' || c.relname as \"qualified\", a.attname as \"column\" from pg_attribute a join pg_class c on c.oid = a.attrelid join pg_namespace n on n.oid = c.relnamespace where a.atttypid = 'timestamp'::regtype and not a.attisdropped", []);
  const found = dates.filter(([table, column]) => zoneless.some((z) => (z.table === table || z.qualified === table) && z.column === column)).map(([table, column]) => `"${table}"."${column}"`);
  if (found.length) throw new TypeError(`Better Auth can't tell what time ${found[0]} holds${found.length > 1 ? `, nor ${found.length - 1} more of its columns` : ""}: a Postgres timestamp names no time zone, libraries write one in different zones, and this process is not in UTC. Make each a timestamptz (alter column … type timestamptz using … at time zone 'UTC', or the zone it was written in).`);
}

/** `rows` as Better Auth reads them: a date as a Date, and an integer past 32 bits as a number. A joined table's columns are under names Better Auth gives them. */
export function read(rows: any[], query: unknown, fields: Fields, zone: string | undefined): any[] {
  if (!rows.length) return rows;
  const own = fields.get(tableOf(query));
  const dates = new Set(Object.keys(rows[0]).filter((name) => own?.get(name) === "date" || [...fields].some(([table, columns]) => name.startsWith(`_joined_${table}_`) && columns.get(name.slice(table.length + 9)) === "date")));
  for (const row of rows) {
    for (const [name, value] of Object.entries(row)) {
      if (typeof value === "string" && dates.has(name)) row[name] = dateOf(value, zone);
      else if (typeof value === "bigint") row[name] = Number.isSafeInteger(Number(value)) ? Number(value) : String(value);
    }
  }
  return rows;
}

/** A date from its text, in `zone` where it names none. */
function dateOf(text: string, zone = "Z"): Date {
  const iso = text.replace(" ", "T");
  return new Date(/T.*(?:Z|[+-]\d\d(?::?\d\d)?)$/.test(iso) || !iso.includes("T") || zone === "local" ? iso : `${iso}${zone}`);
}

/** A value as the database takes it: a Date as its text, which on MySQL names no zone, so it is written in the target's; and there an integer as a BigInt, since an older mysql2 binds a number as a DOUBLE, which MySQL takes for no LIMIT. */
export function written(v: unknown, { database, zone }: Target): unknown {
  if (!(v instanceof Date)) return database === "mysql" && Number.isInteger(v) ? BigInt(v as number) : v;
  if (database !== "mysql") return v.toISOString();
  // The driver's own text of it, by which the zone is told.
  if (!zone) return v;
  const minutes = zone === "local" ? -v.getTimezoneOffset() : zone === "Z" ? 0 : +`${zone[0]}1` * (+zone.slice(1, 3) * 60 + +zone.slice(4));
  return new Date(+v + minutes * 60_000).toISOString().slice(0, -1).replace("T", " ");
}
