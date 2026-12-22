// A Postgres query defined by its columns' kinds and its parameters' types, resolved to the readers
// and writers a build step's module names outright (src/postgres-values.ts): what `defineQuery`
// runs, and a module or a file an earlier reylo wrote.
import { EFFECT_SQL, type AnyClient, type EffectSql, type Inputs, type QueryModule } from "./execute.ts";
import { bareName, holdsWholeArrays, type EngineType } from "./engine-type.ts";
import { arrayReader, arrayWriter, numericWriter, writeBytes, writeFloat, writeInstant, writeInterval, writeJsonText, writeWallClock } from "./postgres-values.ts";
import { bunPostgres } from "./drivers-postgres.ts";
import { ARRAY_OIDS, builtin, fieldDecoders, liveKindsOf, SCALAR_OIDS } from "./postgres-live.ts";
import { rowOf } from "./row.ts";
import { on, required, type Param, type Read, type Statement, type Write } from "./statement.ts";
import { allReaders, coercePostgres, describe, elementKind, exactJson, holdsDecimal, hstoreText, isRareKind, isRowKind, numbersInJson, ParameterError, postgresLiteral, textDecoder, vectorText, wholeArrayKind, withinDimensions, type JsonNumbers, type Kind } from "./values.ts";

type Module = QueryModule<"postgres">;

/** The reader of a column of `kind`, from the text the server writes, or with `converted` from the value Bun.sql made of it; none where the text is its value. */
function readerOf(q: Module, i: number, kind: Kind, delim?: string, converted = false): Read | undefined {
  const [name] = q.columns![i]!;
  const plan = q.nonFinite?.[i];
  const codec = q.codecs?.[name];
  const exact = plan !== undefined && holdsDecimal(plan);
  const element = elementKind(kind);
  let read: Read | undefined;
  if (converted) read = !BUN_KINDS.test(kind) ? (v) => v : (v, column) => withinDimensions(coercePostgres(kind, v, column, delim, "decoded", exact), kind, column, undefined, q.nestedArrays === true);
  else if (isRareKind(element) || wholeArrayKind(element) !== undefined) {
    const decode = textDecoder(kind, delim, exact);
    read = (x: string, column) => withinDimensions(decode(x), kind, column, undefined, q.nestedArrays === true);
  } else {
    const scalar = exact && element === "json" ? (exactJson as Read) : (allReaders[element] as Read | undefined);
    // An array of JSON is held to its dimensions whatever the project allows: its value can't tell a level from a JSON array.
    read = element === kind ? scalar : arrayReader(scalar, delim, q.nestedArrays && element !== "json" ? Infinity : (kind.length - element.length) / 2);
  }
  if (plan) read = numbersRead(read!, plan, q);
  if (codec !== undefined) {
    const inner = read;
    read = (x, column) => q.codecRuntime!.decodePlan(codec, inner ? inner(x, column) : x, column, q.libraries);
  }
  return read;
}

/** The kinds Bun.sql gives in another form than `.run()` does; every other value is as `.run()` gives it. */
const BUN_KINDS = /^(bool|int8|money|date|timestamp|timestamptz|interval|bytes|vector|hstore|point|line|lseg|box|path|polygon|circle)$|^\(|^(multi)?range:|\[\]$|\|/;

const numbersRead = (inner: Read, plan: JsonNumbers, q: Module): Read => (x, column) =>
  numbersInJson(inner(x, column), plan, column, (codec, text) => q.codecRuntime!.decodePlan(codec as never, text, column, q.libraries));

const refusing = (name: string) => (message: string): never => {
  throw new ParameterError(`Parameter "${name}" ${message}`);
};

/** The writer of a value of `type`, which is no array; none where every driver writes the value as Postgres reads it. */
function scalarWriter(type: EngineType, kind: Kind): Write | undefined {
  if (type.kind === "json") return writeJsonText;
  switch (kind) {
    case "vector":
      return (v, name) => {
        if (!Array.isArray(v)) return v;
        const what = `is a pgvector ${bareName(type)}`;
        if (!v.length) refusing(name)(`${what}, which has one dimension at least; got an empty array.`);
        v.forEach((e, i) => typeof e === "number" && Number.isFinite(e) || refusing(name)(`${what}, an array of finite numbers, and the element at [${i}] is ${typeof e === "string" ? JSON.stringify(e) : typeof e === "number" ? e : typeof e}.`));
        return vectorText(v);
      };
    case "hstore":
      return (v, name) => (typeof v === "object" ? hstoreText(v, refusing(name)) : v);
    case "money":
      // Postgres rounds a value past the cents a money holds without an error.
      return (v, name) => (typeof v === "string" && /^-?\d+(?:\.\d{1,2}0*)?$/.test(v) ? v : refusing(name)(`is a Postgres money, which holds cents: pass its decimal text, with two digits after the point at most (1234.56); got ${describe(v)}.`));
    case "bytes":
      return writeBytes;
    case "timestamptz":
      return writeInstant;
    case "date":
    case "timestamp":
      return writeWallClock;
    case "interval":
      return writeInterval;
    case "decimal":
      return type.kind === "decimal" && !(type.nan && type.infinity) ? numericWriter(type.nan === true) : undefined;
    case "float":
    case "unknown":
      return writeFloat;
  }
  return isRareKind(kind) ? (v, name) => postgresLiteral(type, v, (message) => refusing(name)(`is ${message}`)) : undefined;
}

/** A parameter's writer by its type and kind. */
export function writerOf(input: Inputs[string]): Write | undefined {
  const { type } = input;
  const kind = input.kind!;
  if (type.kind !== "array" || !kind.endsWith("[]")) return scalarWriter(type, kind);
  const element = elementKind(kind);
  // An array of whole arrays (of a domain over an array type) goes as an array of each one's own literal.
  if (holdsWholeArrays(type)) return arrayWriter((v, name) => postgresLiteral(type.element.type, v, (message) => refusing(name)(`is an array of arrays, each element ${message}`)), input.delimiter, "json");
  let inner: EngineType = type;
  for (let k = kind; k.endsWith("[]"); k = k.slice(0, -2)) if (inner.kind === "array") inner = inner.element.type;
  return arrayWriter(scalarWriter(inner, element), input.delimiter, element);
}

/** A typed JSON, structured, coded or `never` parameter's writer, around the writer of its type, by the checks the query passes. */
function paramOf(q: Module, name: string): Param {
  if (q.fixed !== undefined && Object.hasOwn(q.fixed, name)) return [name, 1, q.inputs?.[name] && writerOf(q.inputs[name]!), q.fixed[name]];
  const input = q.inputs?.[name];
  if (input === undefined) return [name, 1];
  const { type, schema, codec, members } = input;
  const strict = input.nullable === false;
  if (schema !== undefined) {
    const { cloneJson, validate, withDefaults } = q.checks!;
    return [name, 2, (v, _, bound) => {
      if (v === undefined && schema !== null && typeof schema === "object" && "default" in schema) v = cloneJson((schema as { default: unknown }).default);
      if (v === undefined || v === null) return strict ? (v === undefined || validate(schema, null) ? required(name, v) : "null") : null;
      v = withDefaults(schema, v);
      const failure = validate(schema, v);
      if (failure) throw new ParameterError(`Parameter "${name}"${failure.path ? ` at ${failure.path}` : ""} ${failure.message}.`);
      return writeJsonText(v, name, bound);
    }];
  }
  let write = members === undefined ? writerOf(input) : ((v, _, bound) => {
    const { prepareRows, rowsOf } = q.checks!;
    return writeJsonText(prepareRows(name, rowsOf(type, members), v, "postgres", q.structured?.some((s) => s.name === name) ?? false).value, name, bound);
  }) as Write;
  if (codec !== undefined) {
    const inner = write;
    write = (v, _, bound) => {
      const coded = q.codecRuntime!.encodePlan(codec, v, name, "postgres", q.libraries);
      return inner ? inner(coded, name, bound) : coded;
    };
  }
  const nulls = !strict || (type.kind === "unknown" && members === undefined) ? 1 : type.kind === "json" ? 2 : 0;
  return [name, nulls, write];
}

const holdsMoney = (t: EngineType): boolean => (t.kind === "opaque" ? bareName(t) === "money" : t.kind === "array" ? holdsMoney(t.element.type) : t.kind === "struct" && t.fields.some((f) => holdsMoney(f.type)));

const moneyLocales = new WeakSet<object>();
const MONEY = { dialect: "postgres", sql: "select 1234.50::numeric::money::text as m", bare: 1, params: [], row: (v) => v[0] } satisfies Omit<Statement<"postgres">, "drivers">;

/** The check that a session writes a money in the C locale's form, before a statement with a money parameter runs: once per client. */
const moneyCheck = (name: string) => async (c: AnyClient, q: Statement<"postgres">): Promise<void> => {
  // Effect's client is wrapped anew for each run, and names the one it stands for.
  const effect = (c as unknown as Partial<EffectSql>)[EFFECT_SQL];
  const key = effect?.dialect === "postgres" ? effect.key : c;
  if (moneyLocales.has(key)) return;
  let written: unknown;
  try {
    [written] = await on(q, c, (d, own) => d.run?.(own, { ...MONEY, drivers: q.drivers }, { text: MONEY.sql, values: [], marks: undefined }));
  } catch {
    // The statement itself meets whatever stopped this one, and reports it.
    return;
  }
  if (written !== "$1,234.50") throw new ParameterError(`Parameter "${name}" is a Postgres money, which Postgres reads in the session's lc_monetary, and this session writes 1234.50 as ${JSON.stringify(written)}, not the C locale's "$1,234.50", so it could store the parameter as another amount. Set lc_monetary = 'C' on the session, the role or the database, or cast the parameter to numeric in the statement (:${name}::numeric).`);
  moneyLocales.add(key);
};

/** A built-in type of each kind whose values are converted. */
const OIDS = new Map([...Object.keys(SCALAR_OIDS).map(Number), ...ARRAY_OIDS.keys()].flatMap((oid) => (/^(?:text|decimal)/.test(builtin(oid)!.kind) ? [] : [[builtin(oid)!.kind, oid] as const])));

const COUNT = { none: 0, one: 1, maybeOne: 2, many: undefined } as const;

/** The statement `q` defines, run on `drivers`. */
export function resolvePostgres(q: Module, drivers: Statement<"postgres">["drivers"]): Statement<"postgres"> {
  const columns = q.columns;
  const money = Object.entries(q.inputs ?? {}).find(([, input]) => holdsMoney(input.type))?.[0];
  const row = columns && (q.value ? (v: readonly any[]) => v[0] : (q.row ?? rowOf(columns.map(([name]) => name))));
  const live: Statement["live"] = !columns
    ? async (key, fields, load) => ({ row: q.value ? (v) => v[0] : rowOf(fields.map((f) => f.name)), read: (await fieldDecoders(fields, [], key, load)) as Read[] })
    : columns.some(([, kind]) => isRowKind(elementKind(kind)))
      ? async (key, fields, load) => {
          const oid = new Map(fields.map((f) => [f.name, f.oid]));
          const kinds = await liveKindsOf(columns.map(([, kind]) => kind), key, load, columns.map(([name]) => oid.get(name)));
          return { row: row!, read: kinds.map((kind, i) => readerOf(q, i, kind!, columns[i]![2])) };
        }
      : undefined;
  const order = q.order ?? q.params;
  return {
    dialect: "postgres",
    sql: q.text ?? q.sql,
    source: q.source,
    ...(q.sqlcommenter ? {} : { bare: 1 as const }),
    params: order.map((name) => paramOf(q, name)),
    row,
    read: live ? undefined : columns!.map(([, kind, delim], i) => readerOf(q, i, kind, delim)),
    count: COUNT[q.cardinality ?? "many"],
    ...(q.readOnly ? { readOnly: 1 as const } : {}),
    drivers,
    live,
    before: money === undefined ? undefined : moneyCheck(money),
    key: q.key,
    ...(q.ordered ? { ordered: 1 as const } : {}),
    outer: q.outer,
    marks: q.marks,
    composed: undefined,
    codecRuntime: q.codecs && q.codecRuntime,
    // A kind names no one type: any its values are read alike as stands for it.
    oids: columns?.map(([, kind]) => OIDS.get(kind)),
    ...(drivers.includes(bunPostgres)
      ? {
          json: order.flatMap((name, i) => (q.inputs?.[name]?.type.kind === "json" || q.inputs?.[name]?.members || q.inputs?.[name]?.schema !== undefined ? [i] : [])),
          converted: columns?.map(([, kind, delim], i) => readerOf(q, i, kind, delim, true)),
        }
      : {}),
  };
}
