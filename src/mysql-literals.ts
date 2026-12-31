// A value written into a MySQL statement's text, for a server or a client that binds none.
import type { Marks } from "./definition.ts";
import type { Bound } from "./statement.ts";

export const refuse = (why: string): never => {
  throw new Error(`Reylo writes this statement's values into its text, since this server or driver binds none, and ${why}`);
};

/** The places of a statement's values that `typedLiteral` writes. */
export type Typed = Pick<Bound, "decimals" | "times">;

/** The digits before a decimal's point, and its exponent. */
const DIGITS = /^\s*[+-]?0*(\d*)(?:\.\d*)?(?:e([+-]?\d+))?\s*$/i;

/**
 * A DECIMAL's or a TIME's text as its type, where quotes alone would have MySQL compute with the one as
 * a DOUBLE (`price * '0.15'`) and compare the other as text (`time(at) = '10:00:00.000000'`). A
 * prepared statement reads a decimal with 30 digits after its point, which a quotient's own turn on,
 * and a time as the literal, which a cast's rounding to a column's digits is not. Undefined for text of
 * another form, which MySQL is to refuse as it does.
 */
export function typedLiteral(v: unknown, place: number, { decimals, times }: Typed): string | undefined {
  if (typeof v !== "string") return undefined;
  if (times?.includes(place)) return /^-?\d{1,3}:\d\d(?::\d\d(?:\.\d{1,6})?)?$/.test(v) ? `(time'${v}')` : undefined;
  const [, whole, exponent = 0] = (decimals?.includes(place) && DIGITS.exec(v)) || [];
  return whole === undefined || !/\d/.test(v) ? undefined : `cast('${v}' as decimal(65, ${Math.max(0, Math.min(30, 65 - whole.length - Math.max(0, +exponent)))}))`;
}

/** Whether a character beside a placeholder could continue the literal written there (`?e1`, `?abc`), which a space keeps apart. */
const joins = (c: string | undefined) => c !== undefined && /[\w$'"`.]|[^\x00-\x7f]/.test(c);

/** `text` with the placeholder at each mark replaced by what `write` gives for its value. */
export function inlined(text: string, marks: Marks, values: unknown[], write: (v: unknown, place: number) => string): string {
  if (marks.length !== values.length) return refuse(`it has ${marks.length} placeholders for ${values.length} values.`);
  let out = "", at = 0;
  marks.forEach(([start, end], i) => {
    if (text.slice(start, end) !== "?") return refuse(`it holds ${JSON.stringify(text.slice(start, end))} at ${start}, not a placeholder ?.`);
    out += text.slice(at, start) + (joins(text[start - 1]) ? " " : "") + write(values[i], i) + (joins(text[end]) ? " " : "");
    at = end;
  });
  return out + text.slice(at);
}
