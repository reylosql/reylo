// A value written into a MySQL statement's text, for a server or a client that binds none.
import type { Marks } from "./definition.ts";

export const refuse = (why: string): never => {
  throw new Error(`Reylo writes this statement's values into its text, since this server or driver binds none, and ${why}`);
};

/**
 * A DECIMAL's or a TIME's text as the literal of its type, in parentheses, one expression as a bound
 * value is; undefined for text of any other form. In quotes, MySQL would compute with the one as a
 * DOUBLE (`price * '0.15'`) and compare the other as text (`time(at) = '10:00:00.000000'`), where a
 * prepared statement binds each as its type.
 */
export const typedLiteral = (v: unknown): string | undefined =>
  typeof v !== "string" ? undefined : /^[+-]?(?:\d+\.?\d*|\.\d+)$/.test(v) ? `(${v})` : /^-?\d{1,3}:\d\d(?::\d\d(?:\.\d{1,6})?)?$/.test(v) ? `(time'${v}')` : undefined;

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
