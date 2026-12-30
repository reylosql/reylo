// The readers and writers a statement wraps around a column's or a parameter's own, on any
// database: `js.codecs`, the numbers inside a JSON document, and the checks of a typed JSON, a
// structured and a cast parameter. Each is its own export, so that a module imports the ones its
// statement uses.
import { decodeCodec, decodePlan, encodePlan, type Codec, type Libraries, type Plan } from "./codecs.ts";
import type { Dialect } from "./definition.ts";
import type { EngineType, JsonSchema } from "./engine-type.ts";
import { cloneJson, validate, withDefaults, type describes, type Format } from "./json-schema.ts";
import type { Check } from "./checks.ts";
import { prepareRows, rowsOf, variant, type Members, type Structured } from "./rows.ts";
import { required, type Read, type Write } from "./statement.ts";
import { exactJson, needsReading, numbersInJson, ParameterError, type JsonCodec, type JsonNumbers, type Kind } from "./values.ts";

/** A document from its text with its numbers' texts, where it holds a decimal. `parsed` says the driver read it itself. */
export const readExactJson = (v: any, _?: string, parsed?: boolean, holder?: object, key?: string | number): unknown => (typeof v === "string" && !parsed ? exactJson(v, holder, key) : v);

/** Whether an array is of the JSON a schema describes (src/json-schema.ts, `describes`), which only a plan that lets one nest asks (`JsonNumbers`, `nested`). */
type Matches = typeof describes;

/** A document read by `read`, and by `plan` where it holds a value that needs it. */
const planned = (read: Read, plan: JsonNumbers, matches: Matches | undefined, codecOf?: (column: string) => JsonCodec): Read => {
  const needs = needsReading(plan);
  return (v, column, exact) => {
    const held = [read(v, column, exact)], codec = codecOf?.(column);
    return needs(held, 0, held[0], codec) ? numbersInJson(held[0], plan, column, codec, matches, typeof v === "string" ? v : undefined) : held[0];
  };
};
/** A document read by `read`, with the integers and the decimals `plan` places in it, whose every digit JSON.parse would not keep. */
export const numbersReader = (read: Read, plan: JsonNumbers, matches?: Matches): Read => planned(read, plan, matches);
/** The same, each decimal and each date's and time's text as `js.codecs` gives a column's. */
export const codedNumbersReader = (read: Read, plan: JsonNumbers, libraries?: Libraries, matches?: Matches): Read => planned(read, plan, matches, (column) => (codec, text, where = "") => decodeCodec(codec as Codec, text, column, libraries, where));
/** The same, and text of a type whose column gives another value as the column's is read: by the one of `readers` of its kind, none where the text is the value a codec takes, and then by its codecs. */
export const columnNumbersReader = (read: Read, plan: JsonNumbers, readers: Readonly<Record<Kind, Read | undefined>>, libraries?: Libraries, matches?: Matches): Read =>
  planned(read, plan, matches, (column) => (at, text, where = "") => {
    if (typeof at === "string") return decodeCodec(at as Codec, text, column, libraries, where);
    const own = readers[at.column], v = own ? own(text, column) : text;
    return at.codec === undefined ? v : decodePlan(at.codec, v, column, libraries, where);
  });

/** A column's value as `js.codecs` gives its family. */
export const codedReader = (read: Read | undefined, plan: Plan, libraries?: Libraries): Read => (v, column, exact) => decodePlan(plan, read ? read(v, column, exact) : v, column, libraries);
/** A parameter's value from the type `js.codecs` gives its family. */
export const codedWriter = (write: Write | undefined, plan: Plan, dialect: Dialect, libraries?: Libraries): Write => (v, name, bound) => {
  const coded = encodePlan(plan, v, name, dialect, libraries);
  return write ? write(coded, name, bound) : coded;
};

/** A typed JSON parameter (`:p::jsonb('…')`): a value left out takes the schema's default, a key under `properties` too, and the value is held to the schema, with `formats` where it names one. Where the statement takes no NULL for it (`strict`), null is JSON's own, where the schema admits it. */
export const schemaWriter = (json: Write, schema: JsonSchema, strict: boolean, formats?: Format): Write => (v, name, bound) => {
  if (v === undefined && schema !== null && typeof schema === "object" && "default" in schema) v = cloneJson((schema as { default: unknown }).default);
  if (v === undefined || v === null) return strict ? (v === undefined || validate(schema, null, formats) ? required(name, v) : json(null, name, bound)) : null;
  v = withDefaults(schema, v, formats);
  const failure = validate(schema, v, formats);
  if (failure) throw new ParameterError(`Parameter "${name}"${failure.path ? ` at ${failure.path}` : ""} ${failure.message}.`);
  return json(v, name, bound);
};

/** A structured parameter (`:p::rows(…)`), as the JSON the statement reads, each member checked by its own of `checks` (src/checks.ts). In an insert a key every row leaves out takes its column's default: the statement names the columns the rows give (`structured`). */
export const rowsWriter = (dialect: Dialect, type: EngineType, members: Members, checks: readonly Check[], json?: Write, structured?: Structured): Write => {
  const rows = rowsOf(type, members);
  return (v, name, bound) => {
    const { value, present } = prepareRows(name, rows, v, dialect, structured !== undefined, checks);
    if (structured) Object.assign(bound, variant(bound.text, bound.marks, structured, rows.fields, present));
    return json ? json(value, name, bound) : value;
  };
};

/** The text of a time cut to the digits a MySQL cast keeps, which would round it, the last moment of a day up to the next: none in a `time`, and 6 in a `datetime`, unless the cast says how many. */
const cutTo = (cast: string, text: string): string => {
  const [, type, digits = type === "time" ? 0 : 6] = /^(time|datetime|timestamp)(?:\s*\(\s*(\d+)\s*\))?$/.exec(cast) ?? [];
  return type === undefined ? text : text.replace(/\.(\d+)(?=\s*$)/, (_, part: string) => (+digits === 0 ? "" : `.${part.slice(0, +digits)}`));
};

/** A parameter cast with `::` on a database whose own cast changes a value it can't read, checked against the type as written. */
export const castWriter = (dialect: Dialect, check: Check, cast: string, type: EngineType, write?: Write): Write => (v, name, bound) => {
  if (v !== null && v !== undefined)
    check(type, cast, v, dialect, (message) => {
      throw new ParameterError(`Parameter "${name}" ${message}`);
    });
  if (dialect === "mysql" && typeof v === "string") v = cutTo(cast, v);
  return write ? write(v, name, bound) : v;
};
