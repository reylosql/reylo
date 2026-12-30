import { test } from "node:test";
import assert from "node:assert/strict";
import { formats } from "../src/json-formats.ts";
import { validate as validateWith, withDefaults } from "../src/json-schema.ts";

const validate = (schema: Parameters<typeof validateWith>[0], value: unknown) => validateWith(schema, value, formats);

// The run time's JSON Schema 2020-12 validator (src/json-schema.ts). The official JSON Schema Test
// Suite runs over it in lab/json-schema-suite; these are the rules Reylo adds or decides.

test("a default fills a key the value leaves out, never a null one, and never inside a union member", () => {
  const schema = {
    type: "object",
    properties: { done: { type: "boolean", default: false }, tags: { type: "array", default: [] }, note: { type: ["string", "null"], default: "x" } },
    anyOf: [{ properties: { kind: { default: "a" } } }],
  };
  const value = { note: null };
  assert.deepEqual(withDefaults(schema, value), { done: false, tags: [], note: null });
  // The caller's value is left as it was, and each default is a copy.
  assert.deepEqual(value, { note: null });
  const a = withDefaults(schema, {}) as { tags: unknown[] };
  a.tags.push(1);
  assert.deepEqual((withDefaults(schema, {}) as { tags: unknown[] }).tags, []);
});

test("defaults follow the value into nested objects, arrays, allOf, and the branch `if` picks", () => {
  const schema = {
    type: "array",
    items: { type: "object", properties: { n: { default: 1 } }, if: { required: ["big"] }, then: { properties: { size: { default: "L" } } }, else: { properties: { size: { default: "S" } } } },
    allOf: [{ prefixItems: [{ default: { first: true } }] }],
  };
  assert.deepEqual(withDefaults(schema, [{ big: true }, {}]), [{ big: true, n: 1, size: "L" }, { n: 1, size: "S" }]);
  assert.deepEqual(withDefaults({ prefixItems: [{ default: 1 }, { default: 2 }] }, []), [1, 2]);
  const keyed = { patternProperties: { "^x": { properties: { n: { default: 1 } } } }, additionalProperties: { properties: { m: { default: 2 } } } };
  assert.deepEqual(withDefaults(keyed, { x1: {}, y: {} }), { x1: { n: 1 }, y: { m: 2 } });
});

test("a failure names its place as a JSON Pointer", () => {
  const schema = { type: "object", properties: { "a/b": { type: "array", items: { type: "integer", minimum: 0 } } }, unevaluatedProperties: false };
  assert.deepEqual(validate(schema, { "a/b": [1, -1] }), { path: "/a~1b/1", message: "must be at least 0" });
  assert.deepEqual(validate(schema, { c: 1 }), { path: "/c", message: "is a key the schema does not allow" });
  assert.equal(validate(schema, { "a/b": [] }), undefined);
  // `~` and `/` are escaped in every key a path names, in that order, and any other key is as it is.
  for (const [key, segment] of [["a/b", "a~1b"], ["a~b", "a~0b"], ["~1", "~01"], ["ø", "ø"], ["", ""]] as const) {
    const at = (message: string) => ({ path: `/0/${segment}`, message });
    const one = (item: object) => ({ type: "array", items: item });
    assert.deepEqual(validate(one({ properties: { [key]: { type: "integer" } } }), [{ [key]: "x" }]), at("must be integer, got a string"));
    assert.deepEqual(validate(one({ additionalProperties: false }), [{ [key]: 1 }]), at("is a key the schema does not allow"));
    assert.deepEqual(validate(one({ unevaluatedProperties: false }), [{ [key]: 1 }]), at("is a key the schema does not allow"));
    assert.deepEqual(validate(one({ propertyNames: false }), [{ [key]: 1 }]), at("is a key whose name the schema does not allow"));
  }
  // A format is asserted.
  assert.deepEqual(validate({ type: "string", format: "date-time" }, "2026-13-01T00:00:00Z"), { path: "", message: "must be a date-time" });
  assert.equal(validate({ type: "string", format: "date-time" }, "2026-10-20T10:00:00.5+02:00"), undefined);
  // An IPv4 address ends an IPv6 one, and never begins it.
  assert.deepEqual(["::1.2.3.4", "1:2:3:4:5:6:1.2.3.4", "1.2.3.4::", "1::1.2.3.4::"].map((v) => validate({ format: "ipv6" }, v) === undefined), [true, true, false, false]);
});

test("unevaluatedProperties: false sees the keys every applicator at its place evaluated where it passed, and no others", () => {
  const closed = (schema: object) => ({ ...schema, unevaluatedProperties: false });
  const a = { properties: { a: true } };
  for (const schema of [
    closed({ allOf: [a] }),
    closed({ anyOf: [{ required: ["none"] }, a] }),
    closed({ oneOf: [a, { required: ["none"] }] }),
    closed({ if: a }),
    closed({ if: false, else: a }),
    closed({ if: true, then: a }),
    closed({ dependentSchemas: { a } }),
    closed({ allOf: [{ anyOf: [{ if: { required: ["a"] }, then: { oneOf: [{ dependentSchemas: { a } }] } }] }] }),
  ]) {
    assert.equal(validate(schema, { a: 1 }), undefined, JSON.stringify(schema));
    assert.deepEqual(validate(schema, { a: 1, b: 2 }), { path: "/b", message: "is a key the schema does not allow" }, JSON.stringify(schema));
  }
  for (const every of [{ unevaluatedProperties: true }, { additionalProperties: true }]) assert.equal(validate(closed({ anyOf: [every] }), { a: 1, b: 2 }), undefined);
  // A subschema that fails after evaluating `b` evaluates nothing, nor does one inside `not` or at another place.
  const b = { properties: { b: true }, allOf: [false] };
  for (const schema of [closed({ anyOf: [a, b] }), closed({ if: b, else: a }), closed({ ...a, not: b }), closed({ properties: { a: { properties: { b: true } } } })]) {
    assert.deepEqual(validate(schema, { a: { b: 2 }, b: 2 }), { path: "/b", message: "is a key the schema does not allow" }, JSON.stringify(schema));
  }
  // One closed at another place closes only its own.
  const inner = { properties: { a: closed({ allOf: [{ properties: { x: true } }] }) } };
  assert.equal(validate(closed(inner), { a: { x: 1 } }), undefined);
  assert.deepEqual(validate(inner, { a: { x: 1, y: 1 }, b: 1 }), { path: "/a/y", message: "is a key the schema does not allow" });
});

// JSON.stringify writes the value the statement stores: it leaves out a key whose value is
// undefined and writes such an item of an array as null.
test("a value is checked as the JSON it is stored as: a key whose value is undefined is a key left out, and such an item is null", () => {
  const click = { type: "object", properties: { x: { type: "integer" }, button: { type: "string", enum: ["left", "right"], default: "left" } }, required: ["x"], additionalProperties: false };
  // The declared type admits `button?: …`, which a caller may spell as undefined.
  assert.equal(validate(click, { x: 1, button: undefined }), undefined);
  assert.equal(validate(click, { x: 1, extra: undefined }), undefined);
  assert.equal(validate({ type: "object", properties: { x: { type: "integer" } }, unevaluatedProperties: false }, { x: 1, extra: undefined }), undefined);
  assert.match(validate({ type: "object", properties: { x: { type: "integer" } }, unevaluatedProperties: false }, { x: 1, extra: null })!.message, /is a key the schema does not allow/);
  assert.deepEqual(withDefaults(click, { x: 1, button: undefined }), { x: 1, button: "left" });
  // What JSON leaves out is not there for `required`, `minProperties` or `dependentRequired` either.
  assert.match(validate(click, { x: undefined })!.message, /must have the key "x"/);
  assert.match(validate({ type: "object", minProperties: 1 }, { a: undefined })!.message, /at least 1 key/);
  assert.equal(validate({ type: "object", maxProperties: 1 }, { a: 1, b: undefined }), undefined);
  assert.match(validate({ dependentRequired: { a: ["b"] } }, { a: 1, b: undefined })!.message, /must have the key "b" beside "a"/);
  assert.equal(validate({ dependentRequired: { a: ["b"] } }, { a: undefined }), undefined);
  // An array's undefined item, and a hole, are stored as null.
  assert.match(validate({ type: "array", items: { type: "integer" } }, [1, undefined])!.message, /must be integer, got null/);
  assert.match(validate({ type: "array", items: { type: "integer" } }, [1, , 3])!.message, /must be integer, got null/);
  assert.equal(validate({ type: "array", items: { type: ["integer", "null"] } }, [1, undefined]), undefined);
  assert.match(validate({ uniqueItems: true }, [null, undefined])!.message, /no two equal items/);
  assert.match(validate({ uniqueItems: true }, [{ a: 1 }, { a: 1, b: undefined }])!.message, /no two equal items/);
  assert.equal(validate({ const: { a: 1 } }, { a: 1, b: undefined }), undefined);
});

test("a string with no length bound needs no code point iteration", () => {
  const iterator = String.prototype[Symbol.iterator];
  let calls = 0;
  try {
    String.prototype[Symbol.iterator] = function () {
      calls++;
      return iterator.call(this);
    };
    assert.equal(validate({ type: "string" }, "😀".repeat(1000)), undefined);
  } finally {
    String.prototype[Symbol.iterator] = iterator;
  }
  assert.equal(calls, 0);
});

test("length bounds count Unicode code points, including lone surrogates", () => {
  const value = "a😀\ud800";
  assert.equal(validate({ minLength: 3, maxLength: 3 }, value), undefined);
  assert.match(validate({ minLength: 4 }, value)!.message, /at least 4/);
  assert.match(validate({ maxLength: 2 }, value)!.message, /at most 2/);
  assert.match(validate({ maxLength: 0 }, "😀")!.message, /at most 0/);
  assert.match(validate({ pattern: "^a" }, "😀")!.message, /must match/);
});

test("uniqueItems reports the same first pair in small and large arrays", () => {
  const schema = { uniqueItems: true };
  const failure = (i: number, j: number) => ({ path: "", message: `must have no two equal items (${i} and ${j})` });
  const big = 2 ** 60;
  const pairs = [
    [big, BigInt(big)], [-0, 0n], [0, -0], [null, undefined], [Symbol(), () => 0],
    [[, 1], [null, 1n]],
    [{ a: [{ n: 1 }], b: 2 }, { b: 2n, skip: undefined, a: [{ n: 1n, f: () => 0, s: Symbol() }] }],
    [{ ["__proto__"]: 1, constructor: null }, { constructor: null, ["__proto__"]: 1n }],
  ];
  for (const n of [2, 64]) {
    const fill = Array.from({ length: n }, (_, id) => ({ id }));
    for (const [a, b] of pairs) {
      assert.deepEqual(validate(schema, [...fill, a, b]), failure(n, n + 1));
      assert.deepEqual(validate(schema, ["z", "y", a, ...fill, { id: 0 }, b, a]), failure(2, n + 4));
    }
    assert.deepEqual(validate(schema, [...fill, , null]), failure(n, n + 1));
    assert.equal(validate(schema, [...fill, big, BigInt(big) + 1n, BigInt(String(big)), true, 1, "1", 1.5, null, false, 0, [], {}, [1, 2], [2, 1], ["a,b"], ["a", "b"], { a: null }, { b: null }]), undefined);
  }
});

test("uniqueItems stops at a repeat of the first item before reading later items", () => {
  const values = Array.from({ length: 32 }, (_, i) => i);
  values[4] = 0;
  Object.defineProperty(values, 5, { get: () => assert.fail("read past duplicate") });
  assert.match(validate({ uniqueItems: true }, values)!.message, /\(0 and 4\)/);
});

test("a repeat in the prefix can have an earlier match outside it", () => {
  const values: unknown[] = Array.from({ length: 64 }, (_, i) => i);
  let reads = 0;
  values[61] = { get id() { reads++; return 61; } };
  values[62] = { id: 62 };
  const check = (changes: Record<number, number>) => validate({ uniqueItems: true }, Object.assign([...values], changes))!.message;
  assert.match(check({ 60: 1 }), /\(1 and 60\)/);
  assert.match(check({ 3: 2 }), /\(2 and 3\)/);
  assert.match(check({ 5: 4, 60: 2 }), /\(2 and 60\)/);
  assert.equal(reads, 0);
});

test("only the input-order comparison calls a getter, whether in the prefix or in the sorted tail", () => {
  for (const index of [5, 61]) for (const array of [false, true]) {
    const values: unknown[] = Array.from({ length: 64 }, (_, i) => i);
    let reads = 0;
    const get = () => { throw new Error("failed read " + ++reads); };
    values[index] = Object.defineProperty(array ? [] : {}, "0", { get, enumerable: true });
    values[index + 1] = array ? [3] : { 0: 3 };
    values[60] = 2;
    assert.match(validate({ uniqueItems: true }, values)!.message, /\(2 and 60\)/);
    values[60] = 60;
    assert.equal(reads, 0);
    assert.throws(() => validate({ uniqueItems: true }, values), /failed read 1/);
    assert.equal(reads, 1);
  }
});

test("uniqueItems compares array elements by indexed reads, not descriptors", () => {
  const values: unknown[] = Array.from({ length: 64 }, (_, i) => i);
  values[61] = new Proxy([1], { get: (a, k) => k === "0" ? 2 : Reflect.get(a, k) });
  values[62] = [2];
  values[63] = [1.5];
  assert.match(validate({ uniqueItems: true }, values)!.message, /\(61 and 62\)/);
  values[61] = new Proxy([2], { getOwnPropertyDescriptor() { throw new Error("no inspection"); } });
  assert.match(validate({ uniqueItems: true }, values)!.message, /\(61 and 62\)/);
  values[60] = 2;
  values[61] = new Proxy({ x: 2 }, { getOwnPropertyDescriptor() { throw new Error("no inspection"); } });
  values[62] = { x: 3 };
  assert.match(validate({ uniqueItems: true }, values)!.message, /\(2 and 60\)/);
});

test("uniqueItems compares a scalar field before a nested payload, whatever their alphabetical order", () => {
  let reads = 0;
  const values = Array.from({ length: 64 }, (_, id) => ({ id, attributes: { get name() { reads++; return "same"; } } }));
  assert.equal(validate({ uniqueItems: true }, values), undefined);
  assert.equal(reads, 0);
});

test("uniqueItems does not compare every pair of objects with the same keys and a common prefix", () => {
  let reads = 0;
  const rows = Object.freeze(Array.from({ length: 256 }, (_, i) => new Proxy({ a: ["same", null], b: (i * 73) % 256 }, {
    get(target, key) { reads++; return Reflect.get(target, key); },
  })));
  assert.equal(validate({ uniqueItems: true }, rows), undefined);
  assert.ok(reads < rows.length * (rows.length - 1) / 2, `${reads} reads`);
});

test("uniqueItems keeps the direct comparison where equality isn't an ordering", () => {
  const fill = Array.from({ length: 32 }, (_, i) => i);
  const shared = { a: NaN };
  const hidden = Object.defineProperty({ b: 2 }, "a", { value: 1 });
  const schema = { uniqueItems: true };
  assert.equal(validate(schema, [...fill, NaN, NaN]), undefined);
  assert.match(validate(schema, [...fill, shared, { a: NaN }, shared])!.message, /\(32 and 34\)/);
  assert.match(validate(schema, [...fill, { a: 1 }, hidden])!.message, /\(32 and 33\)/);
  assert.equal(validate(schema, [...fill, hidden, { a: 1 }]), undefined);
  assert.match(validate(schema, [1, 2, 2, ...fill])!.message, /\(0 and 4\)/);
  const deep = (value: unknown) => {
    for (let i = 0; i < 256; i++) value = [value];
    return value;
  };
  assert.match(validate(schema, [...fill, deep(1), deep(2), deep(1n)])!.message, /\(32 and 34\)/);
});

test("multipleOf holds a value to a whole multiple, each number read as the decimal JSON writes it", () => {
  for (const [value, of] of [[4.35, 0.01], [0.3, 0.1], [19.99, 0.01], [12391239123, 1e-8], [0, 5], [-15, 5], [1e308, 0.5], [0.075, 0.025], [-0, 5], [1e308, 5e-324]] as const) assert.equal(validate({ multipleOf: of }, value), undefined, `${value} / ${of}`);
  for (const [value, of] of [[4e-9, 5], [1.0000000001, 1], [0.0100000000001, 0.01], [7, 5], [0.0075, 0.01], [3000000000000001, 3], [9007199254740992, 3], [1e17, 7], [1.0000000000000002, 1], [0.30000000000000004, 0.1]] as const) assert.match(validate({ multipleOf: of }, value)?.message ?? "", /must be a multiple of/, `${value} / ${of}`);
  // A divisor JSON Schema forbids divides nothing, and a number JSON cannot write is no multiple.
  for (const [value, of] of [[5, 0], [0, 0], [5, Infinity], [Infinity, 5], [NaN, 5]] as const) assert.match(validate({ multipleOf: of }, value)?.message ?? "", /must be a multiple of/, `${value} / ${of}`);
});

test("a pattern Unicode mode refuses and the plain mode reads is read plainly, and one neither reads still throws", () => {
  // The character class of a widely copied email pattern: `\.` after a range is an error under `u`.
  const email = { type: "string", pattern: "^[\\w-\\.]+@([\\w-]+\\.)+[\\w-]{2,4}$" };
  assert.equal(validate(email, "a.b@example.co"), undefined);
  assert.match(validate(email, "not an email")!.message, /must match the pattern/);
  assert.equal(validate({ patternProperties: { "^x\\-": { type: "integer" } } }, { "x-a": 1 }), undefined);
  // Unicode mode where it reads the pattern: an astral character is one character.
  assert.equal(validate({ type: "string", pattern: "^.$" }, "😀"), undefined);
  assert.throws(() => validate({ type: "string", pattern: "(" }, "a"), SyntaxError);
});

test("an integer takes a BigInt, checked exactly, and refuses a number past 2^53 - 1, which may already be another one", () => {
  // 2^62, a bound a double holds exactly.
  const amount = { type: "integer", minimum: 0, maximum: 4611686018427387904 };
  assert.equal(validate(amount, 9007199254740993n), undefined);
  assert.equal(validate(amount, 4611686018427387904n), undefined);
  assert.match(validate(amount, 4611686018427387905n)!.message, /must be at most 4611686018427387904/);
  assert.match(validate(amount, -1n)!.message, /must be at least 0/);
  assert.equal(validate(amount, 9007199254740991), undefined);
  assert.match(validate({ type: "integer" }, 9007199254740996)!.message, /must be integer, and 9007199254740996 is past 2\^53 - 1, where a number stops being exact, so pass it as a BigInt/);
  assert.match(validate({ type: ["integer", "null"] }, -9007199254740992)!.message, /-9007199254740992 is below -\(2\^53 - 1\)/);
  // Inside `not` and `if` it is still the integer JSON Schema calls it.
  assert.match(validate({ type: "number", not: { type: "integer" } }, 9007199254740996)!.message, /must not match its `not` schema/);
  assert.equal(validate({ if: { type: "integer" }, then: { minimum: 0 }, else: { type: "string" } }, 9007199254740996), undefined);
  // So it is in what `oneOf` and `maxContains` count: 1e20 is both an integer and a number.
  assert.match(validate({ oneOf: [{ type: "integer" }, { type: "number" }] }, 1e20)!.message, /must match only one of its `oneOf` schemas/);
  assert.match(validate({ oneOf: [{ type: "integer" }, { type: "string" }] }, 1e19)!.message, /is past 2\^53 - 1/);
  assert.match(validate({ type: "array", contains: { type: "integer" }, maxContains: 1 }, [5, 1e20])!.message, /must contain at most 1 items/);
  // One past what a 64-bit integer holds is a whole number no 64-bit column takes, which JSON Schema calls an integer.
  assert.equal(validate({ type: "integer" }, 1.2e52), undefined);
  // A number past 2^53 - 1 is still a number, and a BigInt is one too, as JSON writes it.
  assert.equal(validate({ type: "number" }, 9007199254740996), undefined);
  assert.equal(validate({ type: "number" }, 5n), undefined);
  assert.match(validate({ type: "string" }, 5n)!.message, /must be string, got an integer, a BigInt/);
  // Each keyword reads a BigInt by its value, as it reads the number it equals.
  assert.equal(validate({ type: "integer", multipleOf: 3 }, 9007199254740993n), undefined);
  assert.match(validate({ type: "integer", multipleOf: 2 }, 9007199254740995n)!.message, /must be a multiple of 2/);
  assert.equal(validate({ type: "integer", multipleOf: 0.5 }, 3n), undefined);
  assert.equal(validate({ enum: [1, 2] }, 2n), undefined);
  assert.equal(validate({ const: 9007199254740992 }, 9007199254740992n), undefined);
  assert.match(validate({ type: "array", uniqueItems: true }, [1, 1n])!.message, /must have no two equal items \(0 and 1\)/);
  assert.equal(validate({ type: "integer", exclusiveMaximum: 10 }, 9n), undefined);
  assert.match(validate({ type: "integer", exclusiveMinimum: 10 }, 10n)!.message, /must be more than 10/);
  const rounds = { type: "array", items: { type: "object", properties: { lead: { type: "boolean" }, amount: { type: "integer" } }, required: ["amount"] } };
  assert.equal(validate(rounds, [{ lead: true, amount: 9007199254740993n }, { amount: 1 }]), undefined);
  assert.deepEqual(validate(rounds, [{ amount: 1 }, { amount: 9007199254740995 }]), { path: "/1/amount", message: "must be integer, and 9007199254740996 is past 2^53 - 1, where a number stops being exact, so pass it as a BigInt" });
});

test("a value with a toJSON() is held to its schema as JSON.stringify writes it, wherever it stands", () => {
  const text = (value: string) => ({ toJSON: () => value });
  const days = { type: "array", uniqueItems: true, items: { oneOf: [{ type: "object", properties: { on: { type: "string", format: "date" } }, required: ["on"], additionalProperties: false }, { type: "null" }] } };
  const on = (...values: string[]) => values.map((value) => ({ on: text(value) }));
  assert.equal(validate(days, on("2026-12-24", "2026-12-25")), undefined);
  assert.equal(validate(days, on("2026-12-24", "2026-12-24"))?.message, "must have no two equal items (0 and 1)");
  // Past the length a list is sorted to find a pair.
  const many = Array.from({ length: 28 }, (_, i) => `2026-01-${String(i + 1).padStart(2, "0")}`);
  assert.equal(validate(days, on(...many)), undefined);
  assert.equal(validate(days, on(...many, many[20]!))?.message, "must have no two equal items (20 and 28)");
  assert.equal(validate(days, on("soon"))?.path, "/0");
  // Each is given the key it is written under, as JSON.stringify gives it.
  const named = { toJSON: (key: string) => key };
  const keys = { type: "object", properties: { note: { const: "note" }, "a/b": { anyOf: [{ const: "a/b" }] }, list: { items: { enum: ["0", "1"] } } } };
  const value = { note: named, "a/b": named, list: [named, named] };
  assert.equal(validate(keys, value), undefined);
  assert.equal(JSON.stringify(withDefaults(keys, value)), JSON.stringify(value));
});
