import type { Clause } from "./clauses-core.ts";

/** Where a query keeps its statement (src/statement.ts), which an adapter of another copy of Reylo reads too. */
export const MODULE: unique symbol = Symbol.for("reylo.statement");

/** The key of a clause's body (src/clauses-core.ts). */
export const CLAUSE: unique symbol = Symbol.for("reylo.clause");

/** Whether `v` is a clause, which `.extend()` takes. */
export const isClause = (v: unknown): v is Clause => v !== null && typeof v === "object" && CLAUSE in v;
