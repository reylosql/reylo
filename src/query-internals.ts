/** Where a query keeps its statement (src/statement.ts), which an adapter of another copy of Reylo reads too. */
export const MODULE: unique symbol = Symbol.for("reylo.statement");
