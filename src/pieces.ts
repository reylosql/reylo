// The readers and writers a statement wraps around a column's or a parameter's own, on any
// database: `js.codecs`, the numbers inside a JSON document, and the checks of a typed JSON, a
// structured and a cast parameter. Each is its own export, so that a module imports the ones its
// statement uses.
import { decodePlan, encodePlan, type Libraries, type Plan } from "./codecs.ts";
import type { Dialect } from "./definition.ts";
import type { EngineType, JsonSchema } from "./engine-type.ts";
import { cloneJson, validate, withDefaults } from "./json-schema.ts";
import { checkCast, prepareRows, rowsOf, variant, type Members, type Structured } from "./rows.ts";
import { required, type Read, type Write } from "./statement.ts";
import { exactJson, numbersInJson, ParameterError, type JsonNumbers } from "./values.ts";

/** A document from its text with its numbers' texts, where it holds a decimal. `parsed` says the driver read it itself. */
export const readExactJson: Read = (v, _, parsed) => (typeof v === "string" && !parsed ? exactJson(v) : v);

/** A document read by `read`, with the 64-bit integers and the decimals `plan` places in it, whose every digit JSON.parse would not keep. */
export const numbersReader = (read: Read, plan: JsonNumbers): Read => (v, column, exact) => numbersInJson(read(v, column, exact), plan, column);
/** The same, each decimal as `js.codecs.decimal` gives one. */
export const codedNumbersReader = (read: Read, plan: JsonNumbers, libraries?: Libraries): Read => (v, column, exact) => numbersInJson(read(v, column, exact), plan, column, (codec, text) => decodePlan(codec as never, text, column, libraries));

/** A column's value as `js.codecs` gives its family. */
export const codedReader = (read: Read | undefined, plan: Plan, libraries?: Libraries): Read => (v, column, exact) => decodePlan(plan, read ? read(v, column, exact) : v, column, libraries);
/** A parameter's value from the type `js.codecs` gives its family. */
export const codedWriter = (write: Write | undefined, plan: Plan, dialect: Dialect, libraries?: Libraries): Write => (v, name, bound) => {
  const coded = encodePlan(plan, v, name, dialect, libraries);
  return write ? write(coded, name, bound) : coded;
};

/** A typed JSON parameter (`:p::jsonb('…')`): a value left out takes the schema's default, a key under `properties` too, and the value is held to the schema. Where the statement takes no NULL for it (`strict`), null is JSON's own, where the schema admits it. */
export const schemaWriter = (json: Write, schema: JsonSchema, strict: boolean): Write => (v, name, bound) => {
  if (v === undefined && schema !== null && typeof schema === "object" && "default" in schema) v = cloneJson((schema as { default: unknown }).default);
  if (v === undefined || v === null) return strict ? (v === undefined || validate(schema, null) ? required(name, v) : "null") : null;
  v = withDefaults(schema, v);
  const failure = validate(schema, v);
  if (failure) throw new ParameterError(`Parameter "${name}"${failure.path ? ` at ${failure.path}` : ""} ${failure.message}.`);
  return json(v, name, bound);
};

/** A structured parameter (`:p::rows(…)`), as the JSON the statement reads. In an insert a key every row leaves out takes its column's default: the statement names the columns the rows give (`structured`). */
export const rowsWriter = (dialect: Dialect, type: EngineType, members: Members, json?: Write, structured?: Structured): Write => (v, name, bound) => {
  const rows = rowsOf(type, members);
  const { value, present } = prepareRows(name, rows, v, dialect, structured !== undefined);
  if (structured) Object.assign(bound, variant(bound.text, bound.marks, structured, rows.fields, present));
  return json ? json(value, name, bound) : value;
};

/** A parameter cast with `::` on a database whose own cast changes a value it can't read, checked against the type as written. */
export const castWriter = (dialect: Dialect, write: Write | undefined, cast: string, type: EngineType): Write => (v, name, bound) => {
  checkCast(name, cast, type, v, dialect);
  return write ? write(v, name, bound) : v;
};
