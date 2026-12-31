// A ClickHouse type's name, read into its parts and written back on one line: the run time's copy
// of the engine's reader (engine/clickhouse/src/types.rs), which the two change together. A
// result carries each column's type by name beside its rows, and a parameter's placeholder its
// own, `{name:Type}`, so the run time reads both: a row's values by the types the result names
// (src/drivers-clickhouse.ts), and a parameter's value as the text its type takes.

/** A type as ClickHouse names it: its name, and the arguments in its parentheses. */
export type Named = { readonly name: string; readonly args: readonly Arg[] };

/** One argument of a type's name. */
export type Arg =
  /** A type: the `String` of `Array(String)`. */
  | { readonly type: Named }
  /** A member and its type: the `x Float64` of `Tuple(x Float64)`. */
  | { readonly member: string; readonly of: Named }
  /** A number: the `18` of `Decimal(18, 4)`. */
  | { readonly number: string }
  /** A string, unescaped: the `UTC` of `DateTime('UTC')`. */
  | { readonly text: string }
  /** An enum's label, unescaped, and its number: `'admin' = 1`. */
  | { readonly label: string; readonly value: number }
  /** Anything else, as written: a JSON type's `max_dynamic_paths = 8`. */
  | { readonly other: string };

const ESCAPES: Readonly<Record<string, string>> = { n: "\n", t: "\t", r: "\r", "0": "\0", b: "\b", f: "\f", a: "\x07", v: "\v", e: "\x1b" };

class Parser {
  i = 0;
  readonly text: string;
  constructor(text: string) {
    this.text = text;
  }

  space(): void {
    while (this.i < this.text.length && /\s/.test(this.text[this.i]!)) this.i += 1;
  }

  peek(): string | undefined {
    this.space();
    return this.text[this.i];
  }

  /** A name: letters, digits and `_`, or one quoted with backquotes or double quotes. */
  name(): string | undefined {
    const c = this.peek();
    if (c === "`" || c === '"') return this.quoted(c);
    const m = /^[A-Za-z_][A-Za-z0-9_]*/.exec(this.text.slice(this.i));
    if (!m) return undefined;
    this.i += m[0].length;
    return m[0];
  }

  /** A string or a quoted name from its opening quote, unescaped. */
  quoted(quote: string): string | undefined {
    let out = "";
    this.i += 1;
    for (;;) {
      const c = this.text[this.i];
      if (c === undefined) return undefined;
      if (c === "\\") {
        const e = this.text[this.i + 1];
        if (e === undefined) return undefined;
        if (e === "x") {
          const code = Number.parseInt(this.text.slice(this.i + 2, this.i + 4), 16);
          if (Number.isNaN(code)) return undefined;
          out += String.fromCharCode(code);
          this.i += 4;
        } else {
          out += ESCAPES[e] ?? e;
          this.i += 2;
        }
      } else if (c === quote && this.text[this.i + 1] === quote) {
        out += quote;
        this.i += 2;
      } else if (c === quote) {
        this.i += 1;
        return out;
      } else {
        out += c;
        this.i += 1;
      }
    }
  }

  number(): string | undefined {
    const m = /^-?[0-9.]+/.exec(this.text.slice(this.i));
    if (!m) return undefined;
    this.i += m[0].length;
    return m[0];
  }

  named(): Named | undefined {
    const name = this.name();
    return name === undefined ? undefined : this.arguments(name);
  }

  /** The type of `name`, with the arguments that follow it in parentheses. */
  arguments(name: string): Named | undefined {
    const args: Arg[] = [];
    if (this.peek() !== "(") return { name, args };
    this.i += 1;
    if (this.peek() === ")") {
      this.i += 1;
      return { name, args };
    }
    for (;;) {
      const arg = this.arg();
      if (arg === undefined) return undefined;
      args.push(arg);
      const next = this.peek();
      if (next === ",") this.i += 1;
      else if (next === ")") {
        this.i += 1;
        return { name, args };
      } else return undefined;
    }
  }

  /** One argument: read as what it is where it ends at a `,` or a `)`, else kept as written. */
  arg(): Arg | undefined {
    this.space();
    const start = this.i;
    const known = this.known();
    if (known !== undefined) {
      const next = this.peek();
      if (next === "," || next === ")") return known;
    }
    this.i = start;
    const raw = this.raw();
    return raw === undefined ? undefined : { other: raw };
  }

  known(): Arg | undefined {
    const c = this.peek();
    if (c === undefined) return undefined;
    if (c === "'") {
      const text = this.quoted("'");
      if (text === undefined) return undefined;
      if (this.peek() !== "=") return { text };
      this.i += 1;
      this.space();
      const number = this.number();
      return number === undefined || !/^-?\d+$/.test(number) ? undefined : { label: text, value: Number(number) };
    }
    if (/[0-9-]/.test(c)) {
      const number = this.number();
      return number === undefined ? undefined : { number };
    }
    let name = this.name();
    if (name === undefined) return undefined;
    // A JSON type's path, which only ever names a member. A part may be empty or open with a digit,
    // as in `a.1`, which a module built before member names with a dot were quoted still holds.
    let path = false;
    while (this.text[this.i] === ".") {
      this.i += 1;
      const c = this.text[this.i];
      let part: string | undefined;
      if (c === "`" || c === '"') part = this.quoted(c);
      else {
        part = /^[A-Za-z0-9_]*/.exec(this.text.slice(this.i))![0];
        this.i += part.length;
      }
      if (part === undefined) return undefined;
      name = `${name}.${part}`;
      path = true;
    }
    const next = this.peek();
    if (next !== undefined && /[A-Za-z_`"]/.test(next)) {
      const of = this.named();
      return of === undefined ? undefined : { member: name, of };
    }
    if (path) return undefined;
    const type = this.arguments(name);
    return type === undefined ? undefined : { type };
  }

  /** The text up to the `,` or `)` that ends an argument, past its own parentheses and strings. */
  raw(): string | undefined {
    const start = this.i;
    let depth = 0;
    for (;;) {
      const c = this.text[this.i];
      if (c === undefined) return undefined;
      if (c === "'" || c === "`" || c === '"') {
        if (this.quoted(c) === undefined) return undefined;
      } else if (c === "(") {
        depth += 1;
        this.i += 1;
      } else if (c === ")" && depth > 0) {
        depth -= 1;
        this.i += 1;
      } else if ((c === "," || c === ")") && depth === 0) break;
      else this.i += 1;
    }
    const text = this.text.slice(start, this.i).trim();
    return text === "" ? undefined : text;
  }
}

/** The type `text` names, or undefined where it is no type's name. */
export function parseType(text: string): Named | undefined {
  const p = new Parser(text);
  const named = p.named();
  p.space();
  return named !== undefined && p.i === text.length ? named : undefined;
}

/** Each name ClickHouse reads a type by in any case, and the type's own (`system.data_type_families`), a colon after each of the server's own names it reads in any case too. */
const NAMES = "Bool:boolean Date: Date32: DateTime:timestamp,datetime32 DateTime64: Decimal:dec,fixed,numeric Decimal32: Decimal64: Decimal128: Decimal256: Enum8=enum FixedString=binary Float32=float,real,single Float64=double,doubleprecision IPv4=inet4 IPv6=inet6 Int8=byte,int1,tinyint Int16=smallint Int32=int,integer,mediumint Int64=bigint,signed UInt8=int1unsigned,tinyintunsigned UInt16=smallintunsigned,year UInt32=integerunsigned,intunsigned,mediumintunsigned UInt64=bigintunsigned,bit,set,unsigned String=binaryvarying,blob,bytea,char,character,charactervarying,charvarying,clob,longblob,longtext,mediumblob,mediumtext,nchar,ncharvarying,nvarchar,text,tinyblob,tinytext,varbinary,varchar,varchar2";
let named: Map<string, string> | undefined;
function ownName(name: string): string {
  if (!named) {
    named = new Map();
    for (const names of NAMES.split(" ")) {
      const [, own = "", also, others = ""] = /^(\w+)([:=])(.*)$/.exec(names)!;
      for (const other of [...(also === ":" ? [own.toLowerCase()] : []), ...others.split(",")]) named.set(other, own);
    }
  }
  return named.get(name.toLowerCase()) ?? name;
}

/** The type a parameter's text names, under ClickHouse's own names where it is written by another (`int`, `varchar(20)`, `Enum('a', 'b')`), as the server reads it. */
export function ownType(text: string): Named | undefined {
  const own = ({ name, args }: Named): Named => {
    const known = ownName(name);
    if (known !== name && /^(?:U?Int|Float|String)/.test(known)) return { name: known, args: [] };
    return { name: known, args: args.map((a, i): Arg => ("type" in a ? { type: own(a.type) } : "member" in a ? { member: a.member, of: own(a.of) } : "text" in a && known.startsWith("Enum") ? { label: a.text, value: i + 1 } : a)) };
  };
  const type = parseType(text.replace(/^\s*(\w+)\s+(precision|varying|unsigned)\b/i, "$1$2"));
  return type && own(type);
}

/** The escape ClickHouse writes in quotes for each character it escapes. */
const ESCAPE_OF: Readonly<Record<string, string>> = { "\0": "\\0", "\b": "\\b", "\t": "\\t", "\n": "\\n", "\f": "\\f", "\r": "\\r", "\\": "\\\\" };

/** Text between `quote`s as ClickHouse writes it: the quote, a backslash, and each of `ESCAPE_OF` escaped, so that a type's name stays on one line. */
function quotedIn(text: string, quote: string): string {
  let out = quote;
  for (const c of text) out += ESCAPE_OF[c] ?? (c === quote ? `\\${c}` : c);
  return out + quote;
}

/** A string as ClickHouse writes one in a type's name: in single quotes, escaped as `quotedIn` says. */
function quotedText(text: string): string {
  return quotedIn(text, "'");
}

/** The words ClickHouse 26.8 writes in backquotes, in any case, though each is letters alone: NULL, which is no name in SQL, and the keywords a query would read as a clause or its modifier. */
const QUOTED_WORDS: ReadonlySet<string> = new Set(["null", "all", "distinct", "table", "select", "from", "values"]);

/**
 * A member's name: as it is where it reads as a name, else in backquotes, as the server writes it.
 * A dot is quoted too: a tuple's member is one name, and only a JSON type reads a bare `a.b` as a
 * path, which the server also writes in backquotes.
 */
function memberName(name: string): string {
  return /^[A-Za-z_][A-Za-z0-9_]*$/.test(name) && !QUOTED_WORDS.has(name.toLowerCase()) ? name : quotedIn(name, "`");
}

/** The type on one line, as ClickHouse names it beside a result's rows: `DateTime64(3, 'UTC')`. */
export function typeName(t: Named): string {
  if (t.args.length === 0) return t.name === "Tuple" ? "Tuple()" : t.name;
  const args = t.args.map((a) => {
    if ("type" in a) return typeName(a.type);
    if ("member" in a) return `${memberName(a.member)} ${typeName(a.of)}`;
    if ("number" in a) return a.number;
    if ("text" in a) return quotedText(a.text);
    if ("label" in a) return `${quotedText(a.label)} = ${a.value}`;
    return a.other;
  });
  return `${t.name}(${args.join(", ")})`;
}

/** A type's name on one line, however it is spaced, or the name as it is where it does not read as one. */
export function canonical(name: string): string {
  const parsed = parseType(name);
  return parsed === undefined ? name.trim() : typeName(parsed);
}

/**
 * Whether a column of the type `column` keeps every value of the type `from` as it is: the run
 * time's copy of the engine's relation (engine/clickhouse/src/types.rs, `kept`), which the two
 * change together and engine/clickhouse/kept.json holds both to. A result's column may come back
 * as any type the one the type check read keeps: ClickHouse folds a value it knows as a statement
 * runs into what the statement computes, so that a CASE one value settles takes its branch's type.
 */
export function kept(from: Named, column: Named): boolean {
  return keeps(plainThrough(column), plainThrough(from));
}

/** `t` without the wrappers that change no value (`plain`), at every depth. */
function plainThrough(t: Named): Named {
  const top = plain(t);
  return { name: top.name, args: top.args.map((a): Arg => ("type" in a ? { type: plainThrough(a.type) } : "member" in a ? { member: a.member, of: plainThrough(a.of) } : a)) };
}

/** A float type's bits of precision, by its name. */
const FLOAT_BITS: Readonly<Record<string, number>> = { BFloat16: 8, Float32: 24, Float64: 53 };

/** The digits of a whole number's furthest value, by its bits past the sign. */
const INTEGER_DIGITS: Readonly<Record<number, number>> = { 7: 3, 8: 3, 15: 5, 16: 5, 31: 10, 32: 10, 63: 19, 64: 20, 127: 39, 128: 39, 255: 77, 256: 78 };

function keeps(to: Named, from: Named): boolean {
  // A Dynamic holds a value of any type as that type, a NULL included, and nothing has the type
  // Nothing but the NULL of a `Nullable(Nothing)` and the elements of an empty array.
  if (to.name === "Dynamic" || from.name === "Nothing") return true;
  const nullable = (t: Named): Named | undefined => (t.name === "Nullable" && t.args.length === 1 && "type" in t.args[0]! ? t.args[0].type : undefined);
  const [heldNull, intoNull] = [nullable(from), nullable(to)];
  if (intoNull !== undefined) return keeps(intoNull, heldNull ?? from);
  // A Variant holds NULL with no Nullable around it.
  if (heldNull !== undefined) return to.name === "Variant" && keeps(to, heldNull);
  if (typeName(to) === typeName(from)) return true;
  if (to.name === "Variant") {
    // A text written to a Variant is read as whichever of its types the text reads as (the
    // server's cast_string_to_variant_use_inference), so only a Variant of text alone keeps one.
    const members = to.args.flatMap((a) => ("type" in a ? [typeName(a.type)] : []));
    const text = from.name === "String" || from.name === "FixedString";
    return (!text || members.length === 1) && members.includes(typeName(from));
  }
  const [whole, intoWhole] = [integerOf(from.name), integerOf(to.name)];
  if (whole && intoWhole) return whole.unsigned === intoWhole.unsigned ? whole.bits <= intoWhole.bits : whole.unsigned && whole.bits < intoWhole.bits;
  const [float, intoFloat] = [FLOAT_BITS[from.name], FLOAT_BITS[to.name]];
  if (float !== undefined && intoFloat !== undefined) return float <= intoFloat;
  // A whole number in a float that holds every one of its width exactly: a signed one's furthest
  // value is a power of two, which a float holds whatever its size.
  if (whole && intoFloat !== undefined) return whole.bits - (whole.unsigned ? 0 : 1) <= intoFloat;
  const [decimal, intoDecimal] = [decimalOf(from), decimalOf(to)];
  // A whole number in a decimal with as many digits before the point as its furthest value has.
  if (whole && intoDecimal) return INTEGER_DIGITS[whole.bits - (whole.unsigned ? 0 : 1)]! <= intoDecimal.precision - Math.min(intoDecimal.scale, intoDecimal.precision);
  if (decimal && intoDecimal) {
    // A decimal is stored as a whole number of 32, 64, 128 or 256 bits. With the same digits after
    // the point in a storage as wide, the stored number is the same one.
    const stored = (digits: number) => (digits <= 9 ? 32 : digits <= 18 ? 64 : digits <= 38 ? 128 : 256);
    const before = (d: { precision: number; scale: number }) => d.precision - Math.min(d.scale, d.precision);
    return decimal.scale <= intoDecimal.scale && (before(decimal) <= before(intoDecimal) || (decimal.scale === intoDecimal.scale && stored(decimal.precision) === stored(intoDecimal.precision)));
  }
  const number = (t: Named, fallback: number) => {
    const a = t.args[0];
    return a !== undefined && "number" in a ? Number(a.number) : fallback;
  };
  const enumOf = (t: Named) => t.name === "Enum8" || t.name === "Enum16";
  if (enumOf(from) && enumOf(to)) return from.args.every((a) => "label" in a && to.args.some((b) => "label" in b && b.label === a.label && b.value === a.value));
  if (from.name === "DateTime" && to.name === "DateTime") return true;
  // A tick of a coarser clock is a whole number of a finer one's. A clock of nanoseconds ends in
  // 2262, before the others', and an instant past its end wraps with no error.
  if (from.name === "DateTime64" && to.name === "DateTime64") {
    const [ticks, into] = [number(from, 3), number(to, 3)];
    return ticks === into || (ticks < into && into < 9);
  }
  // A second is a tick of any finer clock, and a day of the narrower calendar one of the wider:
  // both of the wider types reach further back and further on.
  if ((from.name === "DateTime" && to.name === "DateTime64") || (from.name === "Date" && to.name === "Date32")) return true;
  // True and false are 1 and 0, which every whole number holds.
  if (from.name === "Bool") return intoWhole !== undefined;
  if (from.name === to.name && (from.name === "Array" || from.name === "Map" || from.name === "Tuple")) {
    const parts = (t: Named) => t.args.map((a) => ("type" in a ? { name: undefined, type: a.type } : "member" in a ? { name: a.member, type: a.of } : undefined));
    const [held, into] = [parts(from), parts(to)];
    if (held.includes(undefined) || into.includes(undefined) || held.length !== into.length) return false;
    return held.every((part, i) => {
      const other = into[i]!;
      return (part!.name === undefined || other.name === undefined || part!.name === other.name) && keeps(other.type, part!.type);
    });
  }
  return false;
}

/** What the geometric types are sugar for, each by its name. */
const GEOMETRY: Readonly<Record<string, string>> = {
  Point: "Tuple(Float64, Float64)",
  Ring: "Array(Tuple(Float64, Float64))",
  LineString: "Array(Tuple(Float64, Float64))",
  Polygon: "Array(Array(Tuple(Float64, Float64)))",
  MultiLineString: "Array(Array(Tuple(Float64, Float64)))",
  MultiPolygon: "Array(Array(Array(Tuple(Float64, Float64))))",
};

/**
 * The type a value's bytes and text are read by: without the wrappers that change neither
 * (`LowCardinality`, and a `SimpleAggregateFunction`'s function), a geometric type as what it is
 * sugar for, and a `Nested` as the array of tuples it is.
 */
export function plain(t: Named): Named {
  if (t.name === "LowCardinality" && t.args.length === 1 && "type" in t.args[0]!) return plain(t.args[0].type);
  if (t.name === "SimpleAggregateFunction" && t.args.length === 2 && "type" in t.args[1]!) return plain(t.args[1].type);
  if (t.name === "Nested") return { name: "Array", args: [{ type: { name: "Tuple", args: t.args } }] };
  const sugar = GEOMETRY[t.name];
  return sugar === undefined ? t : parseType(sugar)!;
}

/** An integer type's width and whether it is unsigned, by its name. */
export function integerOf(name: string): { bits: number; unsigned: boolean } | undefined {
  const m = /^(U?)Int(8|16|32|64|128|256)$/.exec(name);
  return m ? { bits: Number(m[2]), unsigned: m[1] === "U" } : undefined;
}

/** A decimal type's precision and scale, by its name and arguments. */
export function decimalOf(t: Named): { precision: number; scale: number } | undefined {
  const number = (at: number) => {
    const a = t.args[at];
    return a !== undefined && "number" in a ? Number(a.number) : undefined;
  };
  const sized: Readonly<Record<string, number>> = { Decimal32: 9, Decimal64: 18, Decimal128: 38, Decimal256: 76 };
  if (t.name === "Decimal") {
    const precision = number(0);
    return precision === undefined ? undefined : { precision, scale: number(1) ?? 0 };
  }
  const precision = sized[t.name];
  const scale = number(0);
  return precision === undefined || scale === undefined ? undefined : { precision, scale };
}
