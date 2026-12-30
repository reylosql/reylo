// The order a Postgres row value's fields are written in. Its text names no field, so Postgres reads
// each by its place, and the database a statement runs on may order a table's columns, or a type's
// fields, otherwise than the one its query was built on: written in the build's order there, one
// field's value would be stored as another's. So the client is asked, before the first statement
// that writes one, how its database orders them.
import { bareName, namedFields, type EngineType } from "./engine-type.ts";
import { clientOf } from "./postgres-rare.ts";
import type { Bound, Statement, Write } from "./statement.ts";
import { geometric, isRawJson } from "./values.ts";
import { refuse } from "./writers.ts";

/** A type the catalog has: its name and its schema, the type its values are made of (an array's elements, a domain's base, a range's bounds; 0 for none), and a row type's fields by name and type, in order. */
type Known = readonly [name: string, schema: string, of: number, fields: readonly (readonly [name: string, type: number])[] | null];
/** What one client's catalog said: the names it has row types of, those types and every type their fields lead to, by oid, and each parameter's type in the live order. */
export type Catalog = { readonly names: Set<string>; readonly types: Map<number, Known>; readonly ordered: WeakMap<EngineType, EngineType> };
const catalogs = /* @__PURE__ */ new WeakMap<object, Catalog>();
const catalogOf = (key: object): Catalog => {
  let catalog = catalogs.get(key);
  if (!catalog) catalogs.set(key, (catalog = { names: new Set(), types: new Map(), ordered: new WeakMap() }));
  return catalog;
};

/** Every row type of `names`, or domain over one, in any schema, and every type its fields lead to, as one JSON text. */
const catalogSql = (names: readonly string[]): string => `with recursive t(oid) as (
  select oid from pg_catalog.pg_type where typtype in ('c', 'd') and typname in (${names.map((name) => `'${name.replace(/'/g, "''")}'`).join(", ")})
  union
  select n.oid from t join pg_catalog.pg_type p on p.oid = t.oid cross join lateral (
    select a.atttypid from pg_catalog.pg_attribute a where p.typrelid <> 0 and a.attrelid = p.typrelid and a.attnum > 0 and not a.attisdropped
    union all select p.typbasetype union all select p.typelem
    union all select r.rngsubtype from pg_catalog.pg_range r where r.rngtypid = p.oid or r.rngmultitypid = p.oid
  ) n(oid) where n.oid >= 10000
)
select coalesce(pg_catalog.json_agg(pg_catalog.json_build_array(p.oid::int8, p.typname, n.nspname,
  coalesce(nullif(p.typbasetype, 0), nullif(p.typelem, 0), (select r.rngsubtype from pg_catalog.pg_range r where r.rngtypid = p.oid or r.rngmultitypid = p.oid), 0)::int8,
  (select pg_catalog.json_agg(pg_catalog.json_build_array(a.attname, a.atttypid::int8) order by a.attnum) from pg_catalog.pg_attribute a where p.typrelid <> 0 and a.attrelid = p.typrelid and a.attnum > 0 and not a.attisdropped)
)), '[]')::text from t join pg_catalog.pg_type p on p.oid = t.oid join pg_catalog.pg_namespace n on n.oid = p.typnamespace`;

/** The names of the outermost row types `t` holds. A type inside one is found by its field's own type. */
const namesOf = (t: EngineType): string[] =>
  t.kind === "array" ? namesOf(t.element.type) : t.kind === "range" || t.kind === "multirange" ? namesOf(t.subtype) : t.kind !== "struct" || geometric(t) !== undefined ? [] : t.label === undefined ? t.fields.flatMap((f) => namesOf(f.type)) : [bareName(t)];

/** The schema a type's label names it in, unquoted. */
const schemaOf = (label: string): string | undefined => {
  const part = /^(?:"((?:[^"]|"")*)"|([^."]*))\./.exec(label);
  return part?.[1]?.replaceAll('""', '"') ?? part?.[2];
};

/** The order of a row value's fields, in words: `(id, name, home (street, city))`. */
const said = (t: EngineType): string =>
  t.kind === "array" ? said(t.element.type) : t.kind === "range" || t.kind === "multirange" ? said(t.subtype) : t.kind === "struct" && geometric(t) === undefined ? `(${namedFields(t).map((f) => `${f.name} ${said(f.type)}`.trimEnd()).join(", ")})` : "";

/** The live row type `oid` is, or its values are made of. */
function rowOf(types: Catalog["types"], oid: number): NonNullable<Known[3]> | undefined {
  let type = types.get(oid);
  while (type && !type[3]) type = types.get(type[2]);
  return type?.[3] ?? undefined;
}
/** The order of a live row type's fields, in the words of `said`. */
const saidLive = (types: Catalog["types"], oid: number): string => {
  const fields = rowOf(types, oid);
  return fields ? `(${fields.map(([name, type]) => `${name} ${saidLive(types, type)}`.trimEnd()).join(", ")})` : "";
};

/** `t` with what `each` makes of the type its values are made of. */
const within = (t: EngineType, each: (t: EngineType) => EngineType | undefined): EngineType | undefined => {
  if (t.kind === "array") {
    const type = each(t.element.type);
    return type && { ...t, element: { ...t.element, type } };
  }
  if (t.kind !== "range" && t.kind !== "multirange") return t;
  const subtype = each(t.subtype);
  return subtype && { ...t, subtype: subtype as typeof t.subtype };
};

/** `t` as the type `oid` of the live database orders its fields, at any depth, or undefined where that type's have other names. */
function asIn(types: Catalog["types"], t: EngineType, oid: number): EngineType | undefined {
  if (t.kind !== "struct" || geometric(t) !== undefined) return within(t, (inner) => asIn(types, inner, oid));
  const live = rowOf(types, oid);
  if (!live) return t;
  const own = new Map(namedFields(t).map((f) => [f.name, f]));
  if (live.length !== own.size) return undefined;
  const fields = [];
  for (const [name, type] of live) {
    const field = own.get(name), ordered = field && asIn(types, field.type, type);
    if (!ordered) return undefined;
    fields.push({ ...field, type: ordered });
  }
  return { ...t, fields };
}

/**
 * `t` with each row value's fields in the live database's order. While the type the query was built
 * on orders them as it did, so is the value written. Otherwise it is written in the order every row
 * type of the name with those fields gives them, whatever its schema, since a `search_path` may find
 * another than the build's did; and refused (`fail`) where two of them differ, where none has those
 * fields, or where the type itself has others, as it can't be written without a guess.
 */
function live(types: Catalog["types"], t: EngineType, fail: (why: string) => never): EngineType {
  if (t.kind !== "struct" || geometric(t) !== undefined) return within(t, (inner) => live(types, inner, fail))!;
  if (t.label === undefined) return { ...t, fields: t.fields.map((f) => ({ ...f, type: live(types, f.type, fail) })) };
  const name = bareName(t), schema = schemaOf(t.label), named = [...types].filter(([oid, [n]]) => n === name && rowOf(types, oid));
  const own = named.find(([, [, n]]) => n === schema), same = own && asIn(types, t, own[0]);
  if (same && said(same) === said(t)) return t;
  const found = named.flatMap(([oid]) => asIn(types, t, oid) ?? []), orders = [...new Set(found.map(said))];
  if (!found.length || (own && !same)) fail(`is a row value of ${t.label}, whose fields were ${said(t)} when the query was built. In this database ${named.length ? `they are ${saidLive(types, (own ?? named[0]!)[0])}` : `there is no type named ${name}`}. Build the query on this database's schema.`);
  if (orders.length > 1) fail(`is a row value, which Postgres reads by its fields' order, and this database has types named ${name} that order them differently: ${orders.join(" and ")}. Give them one order, or pass the value as JSON, read by its fields' names with jsonb_populate_record(null::${t.label}, …).`);
  return found[0]!;
}

/** A value with its arrays, bytes and plain objects copied, so that what the app makes of it after a call is not sent. A Buffer stays one, which JSON writes in its own form. */
const copied = (v: unknown): unknown =>
  Array.isArray(v) ? v.map(copied) : v instanceof Uint8Array ? Uint8Array.prototype.slice.call(v) : isRawJson(v) ? v : v !== null && typeof v === "object" && [Object.prototype, null].includes(Object.getPrototypeOf(v)) ? Object.fromEntries(Object.entries(v).map(([k, e]) => [k, copied(e)])) : v;

/**
 * The writer of a parameter that holds a row value: the one `make` gives of its type with the row
 * value's fields in the live order. Where the client has yet to say it, the value is written again
 * once `rowOrder` has asked. With no client to ask (a Standard Query), it is the build's order.
 */
export const orderedWriter = (type: EngineType, make: (type: EngineType) => Write): Write => {
  const writers = new WeakMap<EngineType, Write>(), names = [...new Set(namesOf(type))];
  const writer = (of: EngineType): Write => {
    let write = writers.get(of);
    if (!write) writers.set(of, (write = make(of)));
    return write;
  };
  return (v, name, bound) => {
    if (!bound.key) return writer(type)(v, name, bound);
    const key = clientOf(bound.key), known = catalogOf(key);
    const write = (v: unknown, on: Bound, catalog: Catalog) => {
      let ordered = catalog.ordered.get(type);
      if (!ordered) {
        ordered = live(catalog.types, type, (why) => {
          // Asked anew by the next call, which may run after the schema was put right.
          if (catalogs.get(key) === catalog) catalogs.delete(key);
          return refuse(name, why);
        });
        catalog.ordered.set(type, ordered);
      }
      return writer(ordered)(v, name, on);
    };
    if (names.every((n) => known.names.has(n))) return write(v, bound, known);
    const place = bound.values.length, kept = copied(v);
    // On a statement of its own, since what the writer notes of the value is noted already.
    (bound.late ??= []).push([names, (catalog) => (bound.values[place] = write(kept, { text: bound.text, values: bound.values.slice(0, place), marks: bound.marks }, catalog))]);
    // Refused here where it is no value of the type, before anything is asked.
    return writer(type)(v, name, bound);
  };
};

/** What a statement with a row value among its parameters asks before it runs: how the database orders the fields its client has not said yet. `first` is what else it asks, and `params` the parameters of a query that binds one at two places. */
export const rowOrder = (first?: NonNullable<Statement["before"]>, params: Statement["params"] = []): NonNullable<Statement["before"]> => (ask, client, bound) => {
  const asked = first?.(ask, client, bound), { late } = bound;
  if (!late) return asked;
  const catalog = catalogOf(clientOf(client)), { names, types } = catalog, missing = () => [...new Set(late.flatMap(([of]) => of))].filter((name) => !names.has(name));
  const again = () => {
    for (const [, write] of late) write(catalog);
    params.forEach((p, i) => typeof p === "number" && (bound.values[i] = bound.values[p]));
  };
  // Another call has asked since: a wait here would let the app's own rollback go first (`moneyCheck`).
  if (!asked && !missing().length) {
    again();
    return undefined;
  }
  return (async () => {
    // Sent at once where nothing comes first, so that the app's own rollback stays behind it.
    if (asked) await asked;
    const unread = missing();
    if (unread.length) {
      for (const [oid, ...type] of JSON.parse(((await ask(catalogSql(unread))) as string | undefined) ?? "[]") as [number, ...Known][]) types.set(oid, type);
      for (const name of unread) names.add(name);
    }
    again();
  })();
};
