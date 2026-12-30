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
import { DecodeError, exactJson, exactly, needsReading, numbersInJson, ParameterError, type JsonLeaf, type JsonNumbers, type Kind, type LeafReader } from "./values.ts";

/** A document from its text with its numbers' texts, where it holds a decimal. `parsed` says the driver read it itself. */
export const readExactJson = (v: any, _?: string, parsed?: boolean, holder?: object, key?: string | number): unknown => (typeof v === "string" && !parsed ? exactJson(v, holder, key) : v);

/** Whether an array is of the JSON a schema describes (src/json-schema.ts, `describes`), which only a plan that lets one nest asks (`JsonNumbers`, `nested`). */
type Matches = typeof describes;

/** A document read by `read`, and by `plan` where it holds a value that needs it, each value of a codec's or a column's by the reader `readerOf` gives. */
const planned = (read: Read, plan: JsonNumbers, matches: Matches | undefined, readerOf?: (at: JsonLeaf) => LeafReader): Read => {
  const needs = needsReading(plan, readerOf);
  return (v, column, exact) => {
    const doc = read(v, column, exact), text = typeof v === "string" ? v : undefined;
    let held = doc;
    if (needs !== undefined && text !== undefined && typeof doc === "object" && doc !== null) {
      // A document that is a geometry is itself read as another value.
      const root: unknown[] = [doc];
      if (!needs(root, 0, doc, column)) return root[0];
      held = (exactly(text) ?? [read(v, column, exact)])[0];
    }
    return numbersInJson(held, plan, column, readerOf, matches, text);
  };
};
/** A document read by `read`, with the integers and the decimals `plan` places in it, whose every digit JSON.parse would not keep. */
export const numbersReader = (read: Read, plan: JsonNumbers, matches?: Matches): Read => planned(read, plan, matches);
/** The same, each decimal and each date's and time's text as `js.codecs` gives a column's. */
export const codedNumbersReader = (read: Read, plan: JsonNumbers, libraries?: Libraries, matches?: Matches): Read => planned(read, plan, matches, coded(libraries));
/** The reader of a value a codec reads by itself. */
const coded = (libraries: Libraries | undefined) => (codec: JsonLeaf): LeafReader => (written, column, where = "") => decodeCodec(codec as Codec, written, column, libraries, where);
/** A reader of a kind's values as a document holds them. `digits` are those of a second's fraction the column's type has, 0 where the plan names none (`JsonColumn`). */
export type WrittenRead = (written: any, column: string, digits?: any) => unknown;
/** The same, and a value whose column gives another than the JSON as the column's is read: by the one of `readers` of its kind, none where the JSON is the value a codec takes, and then by its codecs. */
export const columnNumbersReader = (read: Read, plan: JsonNumbers, readers: Readonly<Record<Kind, WrittenRead | undefined>>, libraries?: Libraries, matches?: Matches): Read =>
  planned(read, plan, matches, (at) => {
    if (typeof at === "string") return coded(libraries)(at);
    const reader = readers[at.column] ?? ((v) => v), { codec, digits } = at;
    const own: LeafReader = (written, column, where) => {
      try {
        return reader(written, column, digits);
      } catch (e) {
        // What a column's reader says to write of the column is of the whole document here.
        if (!where) throw e;
        throw new DecodeError(`Column "${column}" holds, inside its JSON${where}, ${JSON.stringify(written)}, which its type does not hold. To read it, cast it to text inside the JSON.`);
      }
    };
    return codec === undefined ? own : (written, column, where = "") => decodePlan(codec, own(written, column, where), column, libraries, where);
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
