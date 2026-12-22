// The kinds of Postgres's types by oid: the built-in ones, whose oids every database shares, and the
// ones a database created, which only its catalog says. A module declares its columns' kinds, so a
// bundle needs this for a query defined by hand without its columns, and for a row value, whose
// fields the live database orders (src/decode.ts).
import { elementKind, isRowKind, rowFields, rowKind, rowLabel, postgresTypesFor, scalarKind, textDecoder, wholeArrayKind, type Columns, type Decoder, type Kind } from "./values.ts";

export type Field = { name: string; oid: number };

/** Below it the built-in types, whose oids every database shares (FirstGenbkiObjectId). */
export const FIRST_USER_OID = 10000;

export const SCALAR_OIDS: Readonly<Record<number, Kind>> = {
  16: "bool", 17: "bytes", 20: "int8", 21: "int", 23: "int", 26: "int", 700: "float", 701: "float",
  1700: "decimal", 790: "money", 1082: "date", 1114: "timestamp", 1184: "timestamptz", 1186: "interval", 114: "json", 3802: "json",
  600: "point", 601: "lseg", 602: "path", 603: "box", 604: "polygon", 628: "line", 718: "circle",
  3904: "range:int", 3906: "range:decimal", 3908: "range:timestamp", 3910: "range:timestamptz", 3912: "range:date", 3926: "range:int8",
  4451: "multirange:int", 4532: "multirange:decimal", 4533: "multirange:timestamp", 4534: "multirange:timestamptz", 4535: "multirange:date", 4536: "multirange:int8",
};

// Every built-in array type and its element, as Postgres 19's pg_type lists them (none was ever
// renumbered): `_record` is left out, since an array of row values is its text until its column's
// kind says what its fields are.
export const ARRAY_OIDS = new Map<number, number>([
  [143, 142], [199, 114], [271, 5069], [629, 628], [651, 650], [719, 718], [775, 774], [791, 790], [1000, 16], [1001, 17],
  [1002, 18], [1003, 19], [1005, 21], [1006, 22], [1007, 23], [1008, 24], [1009, 25], [1010, 27], [1011, 28], [1012, 29],
  [1013, 30], [1014, 1042], [1015, 1043], [1016, 20], [1017, 600], [1018, 601], [1019, 602], [1020, 603], [1021, 700],
  [1022, 701], [1027, 604], [1028, 26], [1034, 1033], [1040, 829], [1041, 869], [1115, 1114], [1182, 1082], [1183, 1083],
  [1185, 1184], [1187, 1186], [1231, 1700], [1263, 2275], [1270, 1266], [1561, 1560], [1563, 1562], [2201, 1790],
  [2207, 2202], [2208, 2203], [2209, 2204], [2210, 2205], [2211, 2206], [2949, 2970], [2951, 2950], [3221, 3220],
  [3643, 3614], [3644, 3642], [3645, 3615], [3735, 3734], [3770, 3769], [3807, 3802], [3905, 3904], [3907, 3906],
  [3909, 3908], [3911, 3910], [3913, 3912], [3927, 3926], [4073, 4072], [4090, 4089], [4097, 4096], [4192, 4191],
  [5039, 5038], [6150, 4451], [6151, 4532], [6152, 4533], [6153, 4534], [6155, 4535], [6157, 4536], [6442, 6437], [6491, 6490],
]);
const BOX_ARRAY = 1020;
/**
 * The built-in row types below 10000, and their arrays: `record` and `record[]`, and the row types of
 * the catalogs whose oids are fixed (pg_type, pg_attribute, pg_proc, pg_class, pg_database, pg_authid,
 * pg_auth_members, pg_shseclabel, pg_subscription). Every other catalog's row type is 10000 or above.
 */
export const ROW_OIDS = new Set([2249, 2287, 71, 75, 81, 83, 1248, 2842, 2843, 4066, 6101, 210, 270, 272, 273]);

/** A built-in type's kind and its array delimiter; undefined for a type the database created. One object per oid, since every field of every result asks (`fits`). */
export function builtin(oid: number): { readonly kind: Kind; readonly delim: string } | undefined {
  if (!(Number.isInteger(oid) && oid >= 0 && oid < FIRST_USER_OID)) return builtinOf(oid);
  let b = builtins[oid];
  if (b === undefined) builtins[oid] = b = builtinOf(oid) ?? null;
  return b ?? undefined;
}
const builtins = new Array<{ readonly kind: Kind; readonly delim: string } | null | undefined>(FIRST_USER_OID).fill(undefined);

function builtinOf(oid: number): { kind: Kind; delim: string } | undefined {
  const scalar = SCALAR_OIDS[oid];
  if (scalar) return { kind: scalar, delim: "," };
  const element = ARRAY_OIDS.get(oid);
  if (element !== undefined) return { kind: `${SCALAR_OIDS[element] ?? "text"}[]`, delim: oid === BOX_ARRAY ? ";" : "," };
  return oid < FIRST_USER_OID ? { kind: "text", delim: "," } : undefined;
}

// By oid, which every built-in type has below FIRST_USER_OID: an index rather than a hash, since
// every field of every result looks one up.
const builtinDecoders = new Array<Decoder | undefined>(FIRST_USER_OID).fill(undefined);
const exactDecoders = new Array<Decoder | undefined>(FIRST_USER_OID).fill(undefined);
/** A built-in type's decoder by its oid; `exact`, whether JSON is read with its numbers' texts (`exactJson`). */
export function builtinDecoder(oid: number, exact = false): Decoder | undefined {
  const cache = exact ? exactDecoders : builtinDecoders;
  const cached = Number.isInteger(oid) && oid >= 0 && oid < FIRST_USER_OID;
  let d = cached ? cache[oid] : undefined;
  if (d === undefined) {
    const b = builtin(oid);
    if (!b) return undefined;
    d = textDecoder(b.kind, b.delim, exact);
    if (cached) cache[oid] = d;
  }
  return d;
}

// ---------------------------------------------------------------------------------------------
// The types a database created: their kind from the module's columns, or from the catalog.

/** What Reylo learned of one client's types the database created: each oid's kind and delimiter. */
type Learned = Map<number, { kind: Kind; delim: string }>;
const learned = new WeakMap<object, Learned>();
export const learnedOf = (key: object): Learned => {
  let l = learned.get(key);
  if (!l) learned.set(key, (l = new Map()));
  return l;
};

/**
 * Whether a column's kind, as its module gives it, outranks what a client learned of its oid: a row
 * value's, whose oid says nothing of its fields, and an array of whole arrays', which the catalog
 * reads as text where a domain is over an array of a type the database created.
 */
export const byModule = (kind: Kind) => isRowKind(kind) || wholeArrayKind(elementKind(kind)) !== undefined;

/** Rows as arrays of text, from a query that reads the catalog. */
export type Load = (sql: string) => Promise<(string | null)[][]>;

// Every type among `oids`, and every array type's element, with its base type through any number
// of domains and that base type's name (an array of a type whose own output is an array stays
// text, unless it is a domain over a built-in array), a row type's fields as a JSON array of each
// one's name and type, and a range's or a multirange's subtype. An oid goes out as int8, since one
// above 2^31 would wrap as int4.
const catalogSql = (oids: number[]) => {
  const list = `'{${oids.map((o) => Math.trunc(o)).join(",")}}'::pg_catalog.oid[]`;
  return `with recursive d(oid, base) as (
  select oid, typbasetype from pg_catalog.pg_type where typtype = 'd'
  union all
  select d.oid, t.typbasetype from d join pg_catalog.pg_type t on t.oid = d.base where t.typtype = 'd'
)
select e.typarray::int8::text, b.oid::int8::text, (b.typtype = 'c' or b.typcategory = 'A')::text, e.typdelim::text, e.oid::int8::text, b.typname::text,
  case when b.typtype = 'c' then coalesce((select pg_catalog.json_agg(pg_catalog.json_build_array(a.attname, a.atttypid::int8) order by a.attnum) from pg_catalog.pg_attribute a where a.attrelid = b.typrelid and a.attnum > 0 and not a.attisdropped)::text, '[]') end,
  b.typtype::text, (select r.rngsubtype::int8::text from pg_catalog.pg_range r where r.rngtypid = b.oid or r.rngmultitypid = b.oid)
from pg_catalog.pg_type e
join pg_catalog.pg_type b on b.oid = coalesce((select d.base from d join pg_catalog.pg_type t on t.oid = d.base where d.oid = e.oid and t.typtype <> 'd'), e.oid)
where e.typarray = any(${list}) or (e.oid = any(${list}) and e.typcategory <> 'A')`;
};

/**
 * Reads the kinds of the oids the client has not met yet: a type the database created by its
 * name, as the engine names it (pgvector's `vector` is its numbers, an enum its text), a row type
 * by its fields, each field's type read the same way where the client has not met it either, and
 * an array of one its element's kind.
 */
async function learn(key: object, oids: Iterable<number>, load: Load): Promise<void> {
  const known = learnedOf(key);
  const missing = new Set([...oids].filter((oid) => !known.has(oid)));
  if (!missing.size) return;
  const rows = await load(catalogSql([...missing]));
  // A row type's fields, by its base type's oid; the catalog forbids a row type that holds itself.
  const rowTypes = new Map<number, [string, number][]>();
  for (const row of rows) if (row[6]) rowTypes.set(Number(row[1]), JSON.parse(row[6]) as [string, number][]);
  // A range's or a multirange's subtype, by its base type's oid.
  const subtypes = new Map<number, { range: "range" | "multirange"; subtype: number }>();
  for (const row of rows) if (row[8] && (row[7] === "r" || row[7] === "m")) subtypes.set(Number(row[1]), { range: row[7] === "r" ? "range" : "multirange", subtype: Number(row[8]) });
  const unmet = [...new Set([...[...rowTypes.values()].flat().map(([, oid]) => Number(oid)), ...[...subtypes.values()].map((s) => s.subtype)])].filter((oid) => !builtin(oid) && !known.has(oid));
  if (unmet.length) await learn(key, unmet, load);
  const rowKind = (fields: [string, number][]) => `(${fields.map(([field, oid]) => {
    const k = builtin(Number(oid)) ?? known.get(Number(oid)) ?? { kind: "text", delim: "," };
    return JSON.stringify(k.kind.endsWith("[]") && k.delim !== "," ? [field, k.kind, k.delim] : [field, k.kind]);
  }).join(",")})`;
  // An array oid takes its element's kind, never the text its own row as a type would give it.
  const arrays = new Set<number>();
  for (const [array, base, isText, delim, oid, name] of rows) {
    const fields = rowTypes.get(Number(base));
    const range = subtypes.get(Number(base));
    // A domain over an array is a whole array as an element of one (src/values.ts, `{k}`), where
    // its base is a built-in array whose elements a comma separates; any other stays text.
    const whole = isText === "true" && fields === undefined ? builtin(Number(base)) : undefined;
    const element = fields !== undefined ? rowKind(fields) : range !== undefined ? `${range.range}:${(builtin(range.subtype) ?? known.get(range.subtype))?.kind ?? "text"}` : whole?.kind.endsWith("[]") && whole.delim === "," ? `{${whole.kind}}` : isText === "true" ? undefined : (builtin(Number(base))?.kind ?? (name ? scalarKind(name) : "text"));
    if (missing.has(Number(array))) {
      arrays.add(Number(array));
      known.set(Number(array), element === undefined || element.endsWith("[]") ? { kind: "text", delim: "," } : { kind: `${element}[]`, delim: delim ?? "," });
    }
    if (missing.has(Number(oid)) && !arrays.has(Number(oid))) known.set(Number(oid), { kind: wholeArrayKind(element ?? "") ?? element ?? "text", delim: "," });
  }
  for (const oid of missing) if (!known.has(oid)) known.set(oid, { kind: "text", delim: "," });
}

/**
 * The catalog's answer for the types a database created, which only a query with no columns of its
 * own needs: a query defined by hand with `defineQuery` installs it (`postgresCatalog`). A module
 * a build step writes declares every column's kind, so a value of a created type no column declares
 * (one a migration added under `select *`) is read as its text.
 */
export let catalog: typeof learn | undefined;

/** The catalog's reading of the types a database created, for queries without columns (`catalog`). */
export const postgresCatalog = { learn };

/** The catalog's reading for every query of the process, as `defineQuery` installs it. */
export function installPostgresCatalog(c: typeof postgresCatalog): void {
  catalog = c.learn;
}

/**
 * The decoder of each field a result named: a row value's by the module's column, a built-in type's
 * by its oid, a created type's by what the catalog said or by the module's column, which `declared` gives by place.
 * A module's kind is its column's, so it is read off each result's own fields and never kept by
 * oid: on a database whose columns differ from the ones the query was built against (in another
 * order, or one a migration added of the same type), it would decode another column's values.
 */
export async function fieldDecoders(fields: readonly Field[], declared: readonly (Columns[number] | undefined)[], key: object, load: Load, exact = false): Promise<Decoder[]> {
  const created = fields.map((f, i) => [f, i] as const).filter(([f]) => f.oid >= FIRST_USER_OID);
  const known = learnedOf(key);
  // A created type no column of the module's declares (one a migration added under `select *`), or
  // any for a query defined by hand with no columns: the catalog says, where `defineQuery` installed it.
  const unmet = created.filter(([f, i]) => !known.has(f.oid) && !declared[i]).map(([f]) => f.oid);
  if (unmet.length) await catalog?.(key, unmet, load);
  // A declared row value, each named row type it holds in its live order.
  const kinds = await liveKindsOf(declared.map((c) => c?.[1]), key, load, fields.map((f) => f.oid));
  return fields.map((f, i) => {
    const column = declared[i];
    if (column && (byModule(column[1]) || (f.oid >= FIRST_USER_OID && !known.has(f.oid)))) return textDecoder(kinds[i]!, column[2], exact);
    const b = builtinDecoder(f.oid, exact);
    if (b) return b;
    const k = known.get(f.oid) ?? { kind: "text", delim: "," };
    return textDecoder(k.kind, k.delim, exact);
  });
}

/**
 * The fields of each named row type a module reads a row value of, on one client, by the name its
 * kind carries (`rowLabel`), or as `#<oid>` by the oid a result gave a column: each field's name and
 * type, in the order the live database gives a value's fields, or null for a type with none. A row
 * value's text names no field, and the database a query was built against may order a table's
 * columns, or a type's fields, otherwise.
 */
/** A declared row value's kind as `liveRowKind` reads it, on one client, by the module's kind. */
const liveKinds = new WeakMap<object, Map<Kind, Kind>>();
const layouts = new WeakMap<object, Map<string, [string, number][] | null>>();
/** What the catalog said of the types of fields a module doesn't declare, on one client, apart from `learnedOf`, which every query of the client reads. */
const fieldTypes = new WeakMap<object, object>();

/** The key a row type's layout is kept under: the oid a result gave its column, a type the database created, else the name its kind carries. */
const layoutKey = (label: string | undefined, oid: number | undefined): string | undefined => (oid !== undefined && oid >= FIRST_USER_OID ? `#${Math.trunc(oid)}` : label);

/** Reads the live layouts of the row types among `keys` (`layoutKey`) the client has not read yet, in one catalog query (`layouts`). */
async function liveLayouts(key: object, keys: Iterable<string>, load: Load): Promise<Map<string, [string, number][] | null>> {
  let read = layouts.get(key);
  if (!read) layouts.set(key, (read = new Map()));
  const missing = [...new Set(keys)].filter((k) => !read!.has(k));
  if (missing.length) {
    // An oid is its type's, or for an array its element's; a domain over a row type has its base
    // type's fields; a name the database no longer has, none.
    const types = missing.map((k) => (k.startsWith("#") ? `('${k}', (select case when e.typcategory = 'A' then e.typelem else e.oid end from pg_catalog.pg_type e where e.oid = ${k.slice(1)}))` : `('${k.replace(/'/g, "''")}', pg_catalog.to_regtype('${k.replace(/'/g, "''")}')::oid)`));
    const rows = await load(`select n.name, a.attname::text, a.atttypid::int8::text
from (values ${types.join(", ")}) as n(name, oid)
join pg_catalog.pg_type t on t.oid = n.oid
join pg_catalog.pg_attribute a on a.attrelid = coalesce(nullif(t.typrelid, 0), (select b.typrelid from pg_catalog.pg_type b where b.oid = t.typbasetype)) and a.attnum > 0 and not a.attisdropped
order by n.name, a.attnum`);
    // Each layout whole, published once: another read that overlapped this one may have published it first.
    const found = new Map<string, [string, number][]>();
    for (const [k, name, type] of rows) {
      const fields = found.get(k!) ?? [];
      fields.push([name!, Number(type)]);
      found.set(k!, fields);
    }
    for (const k of missing) if (!read.has(k)) read.set(k, found.get(k) ?? null);
  }
  return read;
}

/** The names of the row types `kind` holds, at any depth. */
function labelsOf(kind: Kind, into: Set<string>): Set<string> {
  const row = kind.replace(/(?:\[\])+$/, "");
  if (!isRowKind(row)) return into;
  const label = rowLabel(row);
  if (label !== undefined) into.add(label);
  for (const [, inner] of rowFields(row)) labelsOf(inner, into);
  return into;
}

/**
 * A declared row value's kind, or an array of them, with the fields of each named row type it holds
 * in the order the live type has them, at any depth, a row the statement builds included: each field
 * keeps the module's kind of its name. A field the live type has and the module doesn't (one a
 * migration added) is read by its type, as the catalog reads it, and one the module has and the live
 * type doesn't is left out; neither is matched to another by a guess.
 */
async function liveRowKind(kind: Kind, key: object, load: Load, oid?: number): Promise<Kind> {
  const suffix = /(?:\[\])*$/.exec(kind)![0];
  const row = kind.slice(0, kind.length - suffix.length);
  if (!isRowKind(row)) return kind;
  const label = rowLabel(row);
  // In the module's order, a name a row the statement builds repeats included (`select 1 as x, 2 as x`).
  const entries: (readonly [string, Kind, (string | undefined)?])[] = [];
  for (const [name, inner, delim] of rowFields(row)) entries.push([name, await liveRowKind(inner, key, load), delim]);
  const at = layoutKey(label, oid);
  const live = at === undefined ? undefined : (await liveLayouts(key, [at], load)).get(at);
  if (!live) return rowKind(label, entries) + suffix;
  // A live row type's fields have one name each.
  const declared = new Map(entries.map((e) => [e[0], e] as const));
  const added = live.filter(([name, type]) => !declared.has(name) && !builtin(type)).map(([, type]) => type);
  let iso = fieldTypes.get(key);
  if (!iso) fieldTypes.set(key, (iso = {}));
  if (added.length) await learn(iso, added, load);
  const types = learnedOf(iso);
  return rowKind(label, live.map(([name, type]) => {
    const own = declared.get(name);
    if (own) return own;
    const k = builtin(type) ?? types.get(type) ?? { kind: "text", delim: "," };
    return [name, k.kind, k.kind.endsWith("[]") && k.delim !== "," ? k.delim : undefined] as const;
  })) + suffix;
}

/** The live order of declared row values' fields, which `postgresTypes` carries, so that only an app with a statement that reads a row value bundles the catalog's reading. */
export const postgresRowOrder = {
  async liveRowKinds(key: object, kinds: readonly Kind[], load: Load, oids: readonly (number | undefined)[] = []): Promise<Kind[]> {
    const keys = new Set<string>();
    // Each row's own layout by the oid its result gave it where it can (`layoutKey`), every other by its name.
    kinds.forEach((kind, i) => {
      const top = rowLabel(kind.replace(/(?:\[\])+$/, ""));
      const own = layoutKey(top, oids[i]);
      for (const label of labelsOf(kind, new Set())) if (label !== top || own === top) keys.add(label);
      if (own !== undefined) keys.add(own);
    });
    if (keys.size) await liveLayouts(key, keys, load);
    let cache = liveKinds.get(key);
    if (!cache) liveKinds.set(key, (cache = new Map()));
    const out: Kind[] = [];
    for (let i = 0; i < kinds.length; i++) {
      const id = `${oids[i] ?? ""} ${kinds[i]}`;
      let k = cache.get(id);
      if (k === undefined) cache.set(id, (k = keys.size ? await liveRowKind(kinds[i]!, key, load, oids[i]) : kinds[i]!));
      out.push(k);
    }
    return out;
  },
};

/** Each declared row value's kind among `kinds` with its fields in the live order (`postgresRowOrder`), and every other kind as it is. */
export async function liveKindsOf(kinds: readonly (Kind | undefined)[], key: object, load: Load, oids: readonly (number | undefined)[] = []): Promise<(Kind | undefined)[]> {
  const at = kinds.flatMap((k, i) => (k !== undefined && isRowKind(k) ? [i] : []));
  if (!at.length) return [...kinds];
  const live = await postgresTypesFor(kinds[at[0]!]!).liveRowKinds(key, at.map((i) => kinds[i]!), load, at.map((i) => oids[i]));
  const out = [...kinds];
  at.forEach((i, n) => (out[i] = live[n]));
  return out;
}
