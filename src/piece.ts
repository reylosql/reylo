// A piece of SQL written in place, in whichever of the tags wrote it: `sql` of `reylo`, the tag of
// one of Reylo's own drivers, or postgres.js's, which is its tag on Postgres. A filter takes each of
// them, and so does a statement of the drivers' own tag.

/** The key of the piece `sql` of `reylo` writes (src/clauses-core.ts). */
export const FRAGMENT: unique symbol = Symbol.for("reylo.fragment");

/** The key of the mark of a piece src/tag.ts writes. Each is a registered symbol, which no JSON can carry: a value of a request's never passes for SQL, whatever its shape. */
export const PIECE: unique symbol = Symbol.for("reylo.piece");

/** What a piece holds: its text, and between each part of it a value, a column or another piece. */
export type Pieces = { readonly strings: readonly string[]; readonly args: readonly unknown[] };

/** The piece `value` is, or undefined for a value to bind. */
export function pieceOf(value: any): Pieces | undefined {
  if (typeof value !== "object" || value === null) return undefined;
  if (FRAGMENT in value) return { strings: value[FRAGMENT].strings, args: value[FRAGMENT].values };
  if (PIECE in value) return value;
  // A query of postgres.js's written as a template, which has methods, as no JSON has.
  return value.tagged === true && typeof value.handle === "function" && typeof value.handler === "function" ? value : undefined;
}
