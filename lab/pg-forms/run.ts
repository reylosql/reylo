// Runs every read-only statement of the lab against the local database and prints the rows,
// so the inferred type can be compared with what a driver actually hands back.
// node --env-file=.env --import ../../src/register.ts run.ts
import postgres from "postgres";
import { reylo } from "reylo/adapters/postgres";
import jsonAgg from "./json_agg.sql";
import arrays from "./arrays.sql";
import rows from "./rows.sql";
import aggPlain from "./agg_plain.sql";
import aggGrouped from "./agg_grouped.sql";
import ctePlain from "./cte_plain.sql";
import cteJoin from "./cte_join.sql";
import cteRecursive from "./cte_recursive.sql";
import fnScalar from "./fn_scalar.sql";
import fnSetof from "./fn_setof.sql";
import fnTable from "./fn_table.sql";
import fnSrf from "./fn_srf.sql";
import columns from "./columns.sql";
import joinLeft from "./join_left.sql";
import joinRight from "./join_right.sql";
import joinFull from "./join_full.sql";
import joinNotNull from "./join_notnull.sql";
import paramWhere from "./param_where.sql";
import paramAny from "./param_any.sql";
import paramLimit from "./param_limit.sql";
import paramExpr from "./param_expr.sql";
import paramPositional from "./param_positional.sql";
import views from "./views.sql";
import casts from "./casts.sql";
import types from "./types.sql";

// cte_dml.sql and param_insert.sql write rows, so this script leaves both to the type check.
const sql = postgres(process.env["DATABASE_URL"] ?? "postgres://localhost:5432/postgres");
const db = reylo(sql);
const show = (name: string, cardinality: string, value: unknown) =>
  // A 64-bit integer is a BigInt, which JSON.stringify refuses: printed with its `n`.
  console.log(`${name} [${cardinality}] ${JSON.stringify(value, (_, v) => (typeof v === "bigint" ? `${v}n` : v))}`);

show("json_agg", jsonAgg.cardinality, await db.run(jsonAgg, { id: 1 }));
show("arrays", arrays.cardinality, await db.run(arrays, { id: 1 }));
show("arrays(empty)", arrays.cardinality, await db.run(arrays, { id: 3 }));
show("rows", rows.cardinality, await db.run(rows, { id: 1 }));
show("agg_plain", aggPlain.cardinality, await db.run(aggPlain));
show("agg_grouped", aggGrouped.cardinality, await db.run(aggGrouped));
show("cte_plain", ctePlain.cardinality, await db.run(ctePlain));
show("cte_join", cteJoin.cardinality, await db.run(cteJoin, { id: 1 }));
show("cte_recursive", cteRecursive.cardinality, await db.run(cteRecursive));
show("fn_scalar", fnScalar.cardinality, await db.run(fnScalar, { id: 1 }));
show("fn_scalar(null email)", fnScalar.cardinality, await db.run(fnScalar, { id: 2 }));
show("fn_setof", fnSetof.cardinality, await db.run(fnSetof, { uid: 1 }));
show("fn_table", fnTable.cardinality, await db.run(fnTable));
show("fn_srf", fnSrf.cardinality, await db.run(fnSrf, { id: 1 }));
show("columns", columns.cardinality, await db.run(columns));
show("join_left", joinLeft.cardinality, await db.run(joinLeft));
show("join_right", joinRight.cardinality, await db.run(joinRight));
show("join_full", joinFull.cardinality, await db.run(joinFull));
show("join_notnull", joinNotNull.cardinality, await db.run(joinNotNull));
show("param_where", paramWhere.cardinality, await db.run(paramWhere, { id: 1 }));
show("param_where(miss)", paramWhere.cardinality, await db.run(paramWhere, { id: 999 }));
show("param_any", paramAny.cardinality, await db.run(paramAny, { names: ["ada", "cyd"] }));
show("param_limit", paramLimit.cardinality, await db.run(paramLimit, { n: 2 }));
show("param_expr", paramExpr.cardinality, await db.run(paramExpr, { x: 7, y: "z" }));
show("param_positional", paramPositional.cardinality, await db.run(paramPositional, { 1: 7, 2: "z" }));
show("views", views.cardinality, await db.run(views));
show("casts", casts.cardinality, await db.run(casts, { id: 1, since: "1970-01-01T00:00:00Z" }));
show("types", types.cardinality, await db.run(types, { id: 1 }));
// The runtime shape of a record column: the text Postgres prints.
console.log("typeof rows.pair_anon:", typeof (await db.run(rows, { id: 1 }))!.pair_anon);
console.log("typeof arrays.agg_rows:", typeof (await db.run(arrays, { id: 1 }))!.agg_rows);
await sql.end();
