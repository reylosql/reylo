// A JSON Schema 2020-12 validator for the run time, which has no dependencies: it checks a value
// against the schema a statement writes in a `json('…')` member of a column list or, where it is
// built, a JSON parameter's cast (wiki/typed-json-params.md: JSON
// Schema in its entirety; checks TypeScript cannot say are Reylo's to run). The engine refuses what
// the profile leaves out before a module is written (references, `unevaluatedItems`, a schema in
// `unevaluatedProperties`, the dynamic keywords), so none of those reach this file. A format is
// asserted, as the decision of 2026-10-19 says; a format this file has no rule for checks nothing.

type Schema = boolean | { readonly [key: string]: unknown };
type Object_ = { readonly [key: string]: unknown };

/** Why a value fails a schema: the place in the value, as a JSON Pointer, and what it breaks. */
export type Failure = { path: string; message: string };

/**
 * A fresh copy of a JSON value, such as a schema's `default`, so that filling one in never shares
 * it between calls. A JSON round trip rather than `structuredClone`, which the run time cannot name
 * where a project's tsconfig loads no Node or DOM types (the labs set `"types": []`), and which
 * gives the same copy for a JSON value.
 */
export function cloneJson<T>(value: T): T {
  return value === undefined ? value : JSON.parse(JSON.stringify(value));
}

/** `o` with `value` under `key` as its own key, `__proto__` too, which an assignment would take as the object's prototype. */
function put(o: Record<string, unknown>, key: string, value: unknown): void {
  Object.defineProperty(o, key, { value, writable: true, enumerable: true, configurable: true });
}

/**
 * The value with the schema's defaults filled in, as ajv's `useDefaults` fills them (a
 * JSON parameter's default is its schema's `default`): a key `properties`
 * names and the value lacks takes its `default`, and so does an item `prefixItems` names past the
 * array's end. A key that is null keeps its null. Defaults are filled wherever the schema applies
 * to the value but inside `anyOf`, `oneOf`, `not`, `if`, `contains` and `propertyNames`, whose
 * matches are unknown until the checks run. The value given is not changed: a copy comes back.
 */
export const withDefaults = (schema: Schema, value: unknown, formats?: Format): unknown => reading(formats, () => filled(schema, value));
function filled(schema: Schema, value: unknown, key: string | number = ""): unknown {
  value = asJson(value, key);
  if (schema === null || typeof schema !== "object" || Array.isArray(schema)) return value;
  const s = schema as Object_;
  let out = value;
  if (value !== null && typeof value === "object" && !Array.isArray(value)) {
    const o: Record<string, unknown> = { ...(value as Object_) };
    const properties = (s.properties ?? {}) as Record<string, Schema>;
    for (const key of Object.keys(properties)) {
      const sub = properties[key]!;
      if (!holds(o, key) && sub !== null && typeof sub === "object" && "default" in sub) put(o, key, cloneJson((sub as Object_).default));
    }
    const patterns = patternsOf(s);
    for (const key of Object.keys(o)) {
      if (!written(o[key])) continue;
      let named = false;
      if (Object.prototype.hasOwnProperty.call(properties, key)) {
        named = true;
        o[key] = filled(properties[key]!, o[key], key);
      }
      for (const [re, sub] of patterns) {
        if (re.test(key)) {
          named = true;
          o[key] = filled(sub, o[key], key);
        }
      }
      if (!named && s.additionalProperties !== undefined) o[key] = filled(s.additionalProperties as Schema, o[key], key);
    }
    if (s.dependentSchemas && typeof s.dependentSchemas === "object") {
      for (const [key, sub] of Object.entries(s.dependentSchemas as Record<string, Schema>)) if (holds(o, key)) for (const [k, v] of Object.entries(filled(sub, o) as object)) put(o, k, v);
    }
    out = o;
  } else if (Array.isArray(value)) {
    const a = [...value];
    const prefix = Array.isArray(s.prefixItems) ? (s.prefixItems as Schema[]) : [];
    prefix.forEach((sub, i) => {
      if (i >= a.length && sub !== null && typeof sub === "object" && "default" in sub && a.length === i) a.push(cloneJson((sub as Object_).default));
    });
    for (let i = 0; i < a.length; i++) a[i] = filled(i < prefix.length ? prefix[i]! : (s.items as Schema) ?? true, a[i], i);
    out = a;
  }
  if (Array.isArray(s.allOf)) for (const sub of s.allOf as Schema[]) out = filled(sub, out);
  // Only the branch the value takes: `if` decides it as the checks will.
  if (s.if !== undefined) {
    const branch = check(s.if as Schema, out, "", [], false) ? s.then : s.else;
    if (branch !== undefined) out = filled(branch as Schema, out);
  }
  return out;
}

/** Whether text is of the format a schema names. */
export type Format = (name: string, v: string) => boolean;
/** The reader of the formats of the schema being read (src/json-formats.ts), which one that names none needs not. */
let format: Format | undefined;
function reading<T>(formats: Format | undefined, read: () => T): T {
  const before = format;
  format = formats;
  try {
    return read();
  } finally {
    format = before;
  }
}

/** The first failure of `value` against `schema`, or `undefined` when it passes. A schema that names a format needs `formats`. */
export const validate = (schema: Schema, value: unknown, formats?: Format): Failure | undefined =>
  reading(formats, () => {
    const failures: Failure[] = [];
    check(schema, value, "", failures);
    return failures[0];
  });

/**
 * Whether `value`, read from a document its database wrote, is one `schema` describes: whatever its
 * text's formats say, since a database writes some they refuse (`infinity`, a year BC), and with a
 * number past 2^53 - 1 an integer.
 */
export function describes(schema: Schema, value: unknown): boolean {
  if (typeof schema === "boolean") return schema;
  const shape = shapes.get(schema) ?? (unformatted(schema) as Schema);
  shapes.set(schema, shape);
  return check(shape, value, "", [], false) !== undefined;
}

/** Each schema `describes` was asked of without its formats, once. */
const shapes = new WeakMap<object, Schema>();

/** A schema without its text's formats, a literal as it is. */
function unformatted(schema: unknown): unknown {
  if (Array.isArray(schema)) return schema.map(unformatted);
  if (schema === null || typeof schema !== "object") return schema;
  const kept = Object.entries(schema).filter(([key, v]) => key !== "format" || typeof v !== "string");
  return Object.fromEntries(kept.map(([key, v]) => [key, key === "const" || (key === "enum" && Array.isArray(v)) ? v : unformatted(v)]));
}

/** What a passing check evaluated of an object's keys, for `unevaluatedProperties: false`. */
type Evaluated = ReadonlySet<string>;
/** What a pass that gathered no keys returns: the value is no object, or nothing reads its keys. Never written. */
const none: Evaluated = new Set();

/** Checks `value`; on failure pushes why and returns `undefined`, on success the keys it evaluated. */
/**
 * `asserted`: whether the schema asserts the value, as everywhere but inside `not` and an `if`,
 * where a whole number past 2^53 - 1 is an integer as JSON Schema says, so that neither turns on
 * Reylo's refusal of one.
 *
 * `gather`: whether an enclosing `unevaluatedProperties: false` at the value's place reads the keys
 * this check evaluates. Nothing else reads them, so an object's keys are gathered only for that
 * one or for the schema's own.
 */
function check(schema: Schema, value: unknown, path: string, out: Failure[], asserted = true, gather = false): Evaluated | undefined {
  if (converts(value)) value = asJson(value, path.slice(path.lastIndexOf("/") + 1).replace(/~1/g, "/").replace(/~0/g, "~"));
  if (schema === true) return none;
  if (schema === false) return fail(out, path, "no value is allowed here");
  if (schema === null || typeof schema !== "object" || Array.isArray(schema)) return none;
  const s = schema as Object_;

  if (s.type !== undefined) {
    const types = Array.isArray(s.type) ? (s.type as string[]) : [s.type as string];
    if (!types.some((t) => is(t, value))) return fail(out, path, `must be ${types.join(" or ")}, got ${kind(value)}`);
    // A whole number past 2^53 - 1 that only an integer admits may already be another one, which
    // JSON would store as given; elsewhere, as inside `not` and `if`, it is an integer as JSON
    // Schema says, and so is one past what a 64-bit integer holds, which no 64-bit column takes.
    if (asserted && typeof value === "number" && !Number.isSafeInteger(value) && Math.abs(value) <= 2 ** 64 && Number.isInteger(value) && !types.some((t) => t !== "integer" && is(t, value))) {
      return fail(out, path, `must be integer, and ${BigInt(value)} is ${value < 0 ? "below -(2^53 - 1)" : "past 2^53 - 1"}, where a number stops being exact, so pass it as a BigInt`);
    }
  }
  if (Array.isArray(s.enum) && !s.enum.some((e) => equal(e, value))) return fail(out, path, `must be one of ${s.enum.map((e) => JSON.stringify(e)).join(", ")}`);
  if ("const" in s && !equal(s.const, value)) return fail(out, path, `must be ${JSON.stringify(s.const)}`);

  if (typeof value === "number" || typeof value === "bigint") {
    // A BigInt compares with a number exactly, as each of these comparisons does.
    if (typeof s.multipleOf === "number" && !multiple(value, s.multipleOf)) return fail(out, path, `must be a multiple of ${s.multipleOf}`);
    if (typeof s.maximum === "number" && value > s.maximum) return fail(out, path, `must be at most ${bound(s.maximum)}`);
    if (typeof s.exclusiveMaximum === "number" && value >= s.exclusiveMaximum) return fail(out, path, `must be less than ${bound(s.exclusiveMaximum)}`);
    if (typeof s.minimum === "number" && value < s.minimum) return fail(out, path, `must be at least ${bound(s.minimum)}`);
    if (typeof s.exclusiveMinimum === "number" && value <= s.exclusiveMinimum) return fail(out, path, `must be more than ${bound(s.exclusiveMinimum)}`);
  }
  if (typeof value === "string") {
    if (typeof s.maxLength === "number" || typeof s.minLength === "number") {
      // The string iterator counts code points, not UTF-16 code units.
      let length = 0;
      for (const _ of value) length++;
      if (typeof s.maxLength === "number" && length > s.maxLength) return fail(out, path, `must be at most ${s.maxLength} characters long`);
      if (typeof s.minLength === "number" && length < s.minLength) return fail(out, path, `must be at least ${s.minLength} characters long`);
    }
    if (typeof s.pattern === "string" && !regex(s.pattern).test(value)) return fail(out, path, `must match the pattern ${s.pattern}`);
    if (typeof s.format === "string" && !format!(s.format, value)) return fail(out, path, `must be a ${s.format}`);
  }
  const evaluated = (gather || s.unevaluatedProperties === false) && value !== null && typeof value === "object" && !Array.isArray(value) ? new Set<string>() : undefined;
  if (Array.isArray(value)) {
    if (typeof s.maxItems === "number" && value.length > s.maxItems) return fail(out, path, `must have at most ${s.maxItems} items`);
    if (typeof s.minItems === "number" && value.length < s.minItems) return fail(out, path, `must have at least ${s.minItems} items`);
    if (s.uniqueItems === true) {
      const pair = duplicate(value);
      if (pair) return fail(out, path, `must have no two equal items (${pair[0]} and ${pair[1]})`);
    }
    const prefix = Array.isArray(s.prefixItems) ? (s.prefixItems as Schema[]) : [];
    for (let i = 0; i < Math.min(prefix.length, value.length); i++) if (!check(prefix[i]!, item(value[i], i), `${path}/${i}`, out, asserted)) return undefined;
    if (s.items !== undefined) for (let i = prefix.length; i < value.length; i++) if (!check(s.items as Schema, item(value[i], i), `${path}/${i}`, out, asserted)) return undefined;
    if (s.contains !== undefined) {
      let matched = 0;
      // At most counts the items JSON Schema counts: an unsafe whole number is an integer there.
      let counted = 0;
      for (let i = 0; i < value.length; i++) {
        if (check(s.contains as Schema, item(value[i], i), path, [], asserted)) matched++;
        if (check(s.contains as Schema, item(value[i], i), path, [], false)) counted++;
      }
      const min = typeof s.minContains === "number" ? s.minContains : 1;
      if (matched < min) return fail(out, path, min === 1 ? "must contain an item that matches its `contains` schema" : `must contain at least ${min} items that match its \`contains\` schema`);
      if (typeof s.maxContains === "number" && counted > s.maxContains) return fail(out, path, `must contain at most ${s.maxContains} items that match its \`contains\` schema`);
    }
  }
  if (value !== null && typeof value === "object" && !Array.isArray(value)) {
    const o = value as Object_;
    const keys = writtenKeys(o);
    if (typeof s.maxProperties === "number" && keys.length > s.maxProperties) return fail(out, path, `must have at most ${s.maxProperties} keys`);
    if (typeof s.minProperties === "number" && keys.length < s.minProperties) return fail(out, path, `must have at least ${s.minProperties} keys`);
    // A key is the object's own: `toString` and `__proto__` are keys only where the value has them.
    const has = (key: string) => holds(o, key);
    if (Array.isArray(s.required)) for (const key of s.required as string[]) if (!has(key)) return fail(out, path, `must have the key "${key}"`);
    if (s.dependentRequired && typeof s.dependentRequired === "object") {
      for (const [key, needs] of Object.entries(s.dependentRequired as Record<string, string[]>)) {
        if (has(key)) for (const need of needs) if (!has(need)) return fail(out, path, `must have the key "${need}" beside "${key}"`);
      }
    }
    const properties = (s.properties ?? {}) as Record<string, Schema>;
    const patterns = patternsOf(s);
    for (const key of keys) {
      const at = `${path}/${pointer(key)}`;
      let named = false;
      if (Object.prototype.hasOwnProperty.call(properties, key)) {
        named = true;
        if (!check(properties[key]!, o[key], at, out, asserted)) return undefined;
      }
      for (const [re, sub] of patterns) {
        if (re.test(key)) {
          named = true;
          if (!check(sub, o[key], at, out, asserted)) return undefined;
        }
      }
      if (named) evaluated?.add(key);
      else if (s.additionalProperties !== undefined) {
        if (!check(s.additionalProperties as Schema, o[key], at, out, asserted)) return s.additionalProperties === false ? fail(out, at, `is a key the schema does not allow`, true) : undefined;
        evaluated?.add(key);
      }
      if (s.propertyNames !== undefined && !check(s.propertyNames as Schema, key, at, [], asserted)) return fail(out, at, `is a key whose name the schema does not allow`);
    }
    if (s.dependentSchemas && typeof s.dependentSchemas === "object") {
      for (const [key, sub] of Object.entries(s.dependentSchemas as Record<string, Schema>)) {
        if (!has(key)) continue;
        const e = check(sub, value, path, out, asserted, !!evaluated);
        if (!e) return undefined;
        if (evaluated) e.forEach((k) => evaluated.add(k));
      }
    }
  }

  // The applicators: a subschema's evaluated keys count only where it passed.
  if (Array.isArray(s.allOf)) {
    for (const sub of s.allOf as Schema[]) {
      const e = check(sub, value, path, out, asserted, !!evaluated);
      if (!e) return undefined;
      if (evaluated) e.forEach((k) => evaluated.add(k));
    }
  }
  if (Array.isArray(s.anyOf)) {
    let any = false;
    for (const sub of s.anyOf as Schema[]) {
      const e = check(sub, value, path, [], asserted, !!evaluated);
      if (e) {
        any = true;
        if (evaluated) e.forEach((k) => evaluated.add(k));
      }
    }
    if (!any) return fail(out, path, "must match one of its `anyOf` schemas");
  }
  if (Array.isArray(s.oneOf)) {
    // The alternatives JSON Schema counts, where an unsafe whole number is an integer; the one that
    // matches is then checked as it asserts the value.
    const matches = (s.oneOf as Schema[]).filter((sub) => check(sub, value, path, [], false));
    if (matches.length !== 1) return fail(out, path, matches.length === 0 ? "must match one of its `oneOf` schemas" : "must match only one of its `oneOf` schemas, and matches more");
    const e = check(matches[0]!, value, path, out, asserted, !!evaluated);
    if (!e) return undefined;
    if (evaluated) e.forEach((k) => evaluated.add(k));
  }
  if (s.not !== undefined && check(s.not as Schema, value, path, [], false)) return fail(out, path, "must not match its `not` schema");
  if (s.if !== undefined) {
    const e = check(s.if as Schema, value, path, [], false, !!evaluated);
    const branch = e ? s.then : s.else;
    if (e && evaluated) e.forEach((k) => evaluated.add(k));
    if (branch !== undefined) {
      const b = check(branch as Schema, value, path, out, asserted, !!evaluated);
      if (!b) return undefined;
      if (evaluated) b.forEach((k) => evaluated.add(k));
    }
  }
  // An object's keys are gathered wherever this schema's `unevaluatedProperties: false` reads them.
  if (evaluated) {
    const o = value as Object_;
    if (s.unevaluatedProperties === false) {
      for (const key of Object.keys(o)) if (written(o[key]) && !evaluated.has(key)) return fail(out, `${path}/${pointer(key)}`, "is a key the schema does not allow");
    }
    // `true` evaluates every key left, for an enclosing `unevaluatedProperties: false`.
    if (s.unevaluatedProperties === true) for (const key of Object.keys(o)) if (written(o[key])) evaluated.add(key);
  }
  return evaluated ?? none;
}

/** A bound as its digits: a whole number past 2^53 prints as 4611686018427388000 otherwise. */
const bound = (n: number) => (Number.isInteger(n) && !Number.isSafeInteger(n) ? BigInt(n).toString() : String(n));

function fail(out: Failure[], path: string, message: string, replace = false): undefined {
  if (replace) out.length = 0;
  out.push({ path, message });
  return undefined;
}

function is(type: string, v: unknown): boolean {
  switch (type) {
    case "null": return v === null;
    case "boolean": return typeof v === "boolean";
    // A BigInt is a whole number, which JSON writes as its digits (src/values.ts, `writeJson`).
    case "number": return (typeof v === "number" && Number.isFinite(v)) || typeof v === "bigint";
    case "integer": return (typeof v === "number" && Number.isInteger(v)) || typeof v === "bigint";
    case "string": return typeof v === "string";
    case "array": return Array.isArray(v);
    case "object": return v !== null && typeof v === "object" && !Array.isArray(v);
    default: return false;
  }
}

function kind(v: unknown): string {
  if (v === null) return "null";
  if (Array.isArray(v)) return "an array";
  if (typeof v === "number") return Number.isInteger(v) ? "an integer" : "a number";
  if (typeof v === "bigint") return "an integer, a BigInt";
  if (typeof v === "object") return "an object";
  return `a ${typeof v}`;
}

/** JSON equality: numbers by value (1, 1.0 and 1n alike), objects by their keys whatever the order. */
function equal(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  // `==` between a BigInt and a number compares their values exactly.
  if ((typeof a === "bigint" && typeof b === "number") || (typeof a === "number" && typeof b === "bigint")) return a == b;
  if (typeof a !== typeof b || a === null || b === null || typeof a !== "object") return false;
  if (Array.isArray(a) !== Array.isArray(b)) return false;
  if (Array.isArray(a)) {
    if (a.length !== (b as unknown[]).length) return false;
    for (let i = 0; i < a.length; i++) if (!equal(item(a[i], i), item((b as unknown[])[i], i))) return false;
    return true;
  }
  const ka = writtenKeys(a as Object_);
  const kb = writtenKeys(b as Object_);
  return ka.length === kb.length && ka.every((k) => holds(b as Object_, k) && equal(item((a as Object_)[k], k), item((b as Object_)[k], k)));
}

// The value is checked as the JSON it is stored as. JSON.stringify leaves out an object's key
// whose value is undefined, a function or a symbol, and writes such an item of an array, a hole
// too, as null: a key left out that way is no key of the object, and such an item is null.
const written = (v: unknown) => v !== undefined && typeof v !== "function" && typeof v !== "symbol";
const holds = (o: Object_, key: string) => Object.prototype.hasOwnProperty.call(o, key) && written(o[key]);
const item = (v: unknown, key: string | number) => (written(v) ? asJson(v, key) : null);
const converts = (v: unknown): v is { toJSON(key: string): unknown } => v !== null && typeof v === "object" && typeof (v as { toJSON?: unknown }).toJSON === "function";
/** A value as JSON.stringify writes it under `key`: what its own `toJSON()` gives, as a Temporal value's text under `js.codecs`, and any other as it is. */
const asJson = (v: unknown, key: string | number): unknown => (converts(v) ? v.toJSON(String(key)) : v);
const writtenKeys = (o: Object_, keys = Object.keys(o)) => keys.filter((key) => written(o[key]));

function duplicate(values: unknown[]): [number, number] | undefined {
  const n = values.length;
  if (n < 16) return scan(values, 0, n);
  // Keep the early exit for repeats of the first two items at a fixed linear cost. A repeat
  // inside a short prefix also bounds the direct scan to a few rows, but needn't be the first
  // pair. With at most sqrt(n) items the probe itself costs fewer than n comparisons.
  const start = 2;
  const early = scan(values, 0, n, start);
  if (early) return early;
  try {
    return indexedDuplicate(values, start);
  } catch (error) {
    if (error !== unordered) throw error;
    return scan(values, start, n);
  }
}

// Only the input-order scan may call a getter: an earlier duplicate can make the read unnecessary.
const unordered = Symbol();
function checkRead(o: object, key: string | number): void {
  try {
    const property = Object.getOwnPropertyDescriptor(o, key);
    if (property ? !property.get : !(key in o)) return;
  } catch {
    // A proxy may refuse inspection even when indexed reads work.
  }
  throw unordered;
}

/** Sort positions, not values. Equal items are neighbours, in input order (a stable sort), so
 * the pair with the lowest first position is the one the direct scan would report. */
function indexedDuplicate(values: unknown[], start: number): [number, number] | undefined {
  const n = values.length;
  const keys = new Map<object, string[]>();
  const checked = new Map<unknown[], number>();
  function names(o: Object_) {
    let result = keys.get(o);
    if (!result) {
      // holds() can find a non-enumerable property too. Such objects need the direct comparison.
      let own: string[];
      let count: number;
      try {
        own = Object.keys(o);
        count = Object.getOwnPropertyNames(o).length;
      } catch {
        throw unordered;
      }
      if (count !== own.length) throw unordered;
      for (const k of own) checkRead(o, k);
      // Compare scalar fields before descending into potentially large shared payloads.
      const nested = (k: string) => (o[k] !== null && typeof o[k] === "object" ? 1 : 0);
      result = writtenKeys(o, own).sort((a, b) => nested(a) - nested(b) || (a < b ? -1 : a > b ? 1 : 0));
      keys.set(o, result);
    }
    return result;
  }
  function compare(a: unknown, b: unknown, depth: number): number {
    if (a === b) return 0;
    if (a === null) return -1;
    if (b === null) return 1;
    // Relational comparisons, like equal(), compare a BigInt and a number exactly.
    if (typeof a === "number" || typeof a === "bigint") {
      if (typeof b !== "number" && typeof b !== "bigint") return -1;
      if (Number.isNaN(a)) {
        if (!Number.isNaN(b)) return -1;
        // NaNs never match, but two references to the same object holding one do. A different
        // object holding NaN could sort between them, so don't rely on adjacency in that case.
        if (depth) throw unordered;
        return 0;
      }
      if (Number.isNaN(b)) return 1;
      return a < b ? -1 : a > b ? 1 : 0;
    }
    if (typeof b === "number" || typeof b === "bigint") return 1;
    if (typeof a !== typeof b) return typeof a < typeof b ? -1 : 1;
    if (typeof a === "string" && typeof b === "string") return a < b ? -1 : 1;
    if (typeof a === "boolean") return a ? 1 : -1;
    // Don't recurse unboundedly into values a direct comparison might never reach.
    if (depth > 128) throw unordered;
    if (Array.isArray(a)) {
      if (!Array.isArray(b)) return -1;
      if (a.length !== b.length) return a.length - b.length;
      // Comparisons always start at zero. Remember how far each array is safe to read,
      // not the values: a proxy can return something different from the descriptor.
      const left = checked.get(a) ?? 0;
      const right = checked.get(b) ?? 0;
      let order = 0;
      let i = 0;
      for (; i < a.length && !order; i++) {
        if (i >= left) checkRead(a, i);
        if (i >= right) checkRead(b, i);
        order = compare(item(a[i], i), item(b[i], i), depth + 1);
      }
      if (i > left) checked.set(a, i);
      if (i > right) checked.set(b, i);
      return order;
    }
    if (Array.isArray(b)) return 1;
    const ka = names(a as Object_);
    const kb = names(b as Object_);
    if (ka.length !== kb.length) return ka.length - kb.length;
    for (let i = 0; i < ka.length; i++) {
      const k = ka[i]!;
      if (k !== kb[i]) return k < kb[i]! ? -1 : 1;
      const order = compare(item((a as Object_)[k], k), item((b as Object_)[k], k), depth + 1);
      if (order) return order;
    }
    return 0;
  }
  const order = (i: number, j: number) => compare(item(values[i], i), item(values[j], j), 0);
  const match = (i: number, j: number) => order(i, j) === 0 && equal(item(values[i], i), item(values[j], j));
  const end = Math.min(16, Math.floor(Math.sqrt(n)));
  for (let i = start; i < end; i++) checkRead(values, i);
  for (let i = start; i < end; i++) for (let j = i + 1; j < end; j++) if (match(i, j)) return scan(values, start, n);
  const positions = Array.from({ length: n - start }, (_, i) => {
    if (i + start >= end) checkRead(values, i + start);
    return i + start;
  });
  positions.sort(order);
  let pair: [number, number] | undefined;
  for (let k = 1; k < positions.length; k++) {
    const i = positions[k - 1]!;
    const j = positions[k]!;
    if ((!pair || i < pair[0]) && match(i, j)) pair = [i, j];
  }
  return pair;
}

function scan(values: unknown[], start: number, end: number, stopAt = end): [number, number] | undefined {
  for (let i = start; i < stopAt; i++) for (let j = i + 1; j < end; j++) if (equal(item(values[i], i), item(values[j], j))) return [i, j];
  return undefined;
}

// Each number is read as the decimal it prints as, the text JSON.stringify stores, and the
// remainder is taken exactly: 0.3 is a multiple of 0.1, and 1.0000000000000002 is none of 1. A
// division of doubles cannot say it: past 2^53 every quotient is whole, and below, 0.3 / 0.1
// misses 3 by a unit in its last place.
function multiple(value: number | bigint, of: number): boolean {
  // JSON Schema asks for a divisor above zero: one that is zero or not finite divides nothing, and
  // nothing divides a value that is not finite.
  if ((typeof value === "number" && !Number.isFinite(value)) || !Number.isFinite(of) || of === 0) return false;
  const [v, ve] = typeof value === "bigint" ? [value, 0] : decimal(value);
  const [o, oe] = decimal(of);
  const e = Math.min(ve, oe);
  return (v * 10n ** BigInt(ve - e)) % (o * 10n ** BigInt(oe - e)) === 0n;
}

/** A finite number as the decimal it prints as: its digits, and the power of ten they are scaled by. */
function decimal(n: number): [digits: bigint, exponent: number] {
  const [mantissa, exponent = "0"] = String(n).split("e");
  const [whole, fraction = ""] = mantissa!.split(".");
  return [BigInt(whole! + fraction), Number(exponent) - fraction.length];
}

const regexes = new Map<string, RegExp>();
/**
 * A pattern as ECMA-262 reads it, with Unicode on, as JSON Schema says. One that Unicode mode
 * refuses and the plain mode reads (`[\w-\.]`, `\-`, in patterns copied from elsewhere) is read
 * plainly, as the databases' own validators read it.
 */
function regex(pattern: string): RegExp {
  let re = regexes.get(pattern);
  if (re) return re;
  try {
    re = /* @__PURE__ */ new RegExp(pattern, "u");
  } catch (unicode) {
    try {
      re = /* @__PURE__ */ new RegExp(pattern);
    } catch {
      throw unicode;
    }
  }
  regexes.set(pattern, re);
  return re;
}

/** `patternProperties` as each pattern's regular expression beside its schema. */
function patternsOf(s: Object_): (readonly [RegExp, Schema])[] {
  return s.patternProperties ? Object.entries(s.patternProperties as Record<string, Schema>).map(([p, sub]) => [regex(p), sub] as const) : [];
}

/** A key as one JSON Pointer segment: a key with neither `~` nor `/` is one as it is. */
function pointer(key: string): string {
  return key.includes("~") || key.includes("/") ? key.replace(/~/g, "~0").replace(/\//g, "~1") : key;
}
