import type { Json } from "reylo";
import { reylo, type Client } from "reylo/adapters/pg";
// A snapshot of what reylo's Postgres analysis produces for one statement form per file.
// Every type below is what the engine emits (the file type-checks green), and a
// `// WRONG: expected <X>` would mark a place where that is still weaker than the database's
// truth; there is none left.
// Both directions of each assignment are pinned, so the check is exact, and
// `Out<typeof q>` pins the cardinality with the row type.

// ---------------------------------------------------------------------------
// 1. json_agg / jsonb_agg of a jsonb_build_object in a correlated subquery
// ---------------------------------------------------------------------------
import jsonAgg from "./json_agg.sql";
import type { Params as JsonAggParams } from "./json_agg.sql";
type JsonAggRow = {
  id: number;
  posts_json: { id: number; title: string; body: string | null }[] | null;
  posts_jsonb: { id: number; views: number }[] | null;
  posts_coalesced: { id: number; at: string | null }[];
};
const jsonAgg1: JsonAggRow | null = null! as Out<typeof jsonAgg>;
const jsonAgg2: Out<typeof jsonAgg> = null! as JsonAggRow | null;
const jsonAgg3: { id: number } = null! as JsonAggParams;
const jsonAgg4: JsonAggParams = null! as { id: number };
// Right in every part: the shape comes out of the constructors, the field nullability out of
// the catalog, the bare aggregate is nullable because an empty set aggregates to NULL, and
// the coalesce guard removes that null. Cardinality maybeOne from the primary key.

// ---------------------------------------------------------------------------
// 2. array(select ...) and array_agg, of scalars and of row(...)
// ---------------------------------------------------------------------------
import arrays from "./arrays.sql";
type ArraysRow = {
  id: number;
  // An ARRAY subquery is never NULL: an empty subquery is `{}`. Its elements are its column's, and
  // these columns are NOT NULL.
  post_ids: number[];
  post_titles: string[];
  // array_agg over no rows is NULL.
  agg_ids: (number | null)[] | null;
  // `record[]` has no driver parser, so the value arrives as the text Postgres prints,
  // `{"(1,hello)","(2,second)"}`.
  agg_rows: string | null;
};
const arrays1: ArraysRow | null = null! as Out<typeof arrays>;
const arrays2: Out<typeof arrays> = null! as ArraysRow | null;

// ---------------------------------------------------------------------------
// 3. row(...) constructors, a composite-typed column, to_jsonb of a whole row
// ---------------------------------------------------------------------------
import rows from "./rows.sql";
type RowsRow = {
  // A row constructor is never NULL, cast to a composite type or not. Uncast, its fields have no
  // names, so it is the text Postgres prints (`(1,ada)`); cast, it is an object of its fields.
  pair_anon: string;
  pair_typed: { a: number | null; b: string | null };
  // Right: to_jsonb(t) gets the whole row's shape, with the JSON twin of every scalar
  // (numeric and int8 as numbers, bytea as text, timestamptz as text). A numeric's NaN and
  // infinities have no JSON number, so to_jsonb writes them as strings, which the run time gives
  // as the numbers they are.
  whole_json: {
    id: number;
    uid: string;
    name: string;
    email: string | null;
    slug: string;
    role: "admin" | "member";
    tags: (string | null)[];
    meta: Json;
    // A numeric inside a document is its exact digits, as its column is.
    score: string | null;
    big: number;
    blob: string | null;
    created_at: string;
  };
  // A whole-row reference is an object of the table's columns, each as a column of its type is;
  // `u` is not on the nullable side of a join, so its row is never NULL.
  whole_row: {
    id: number;
    uid: string;
    name: string;
    email: string | null;
    slug: string;
    role: "admin" | "member";
    tags: (string | null)[];
    meta: Json;
    score: string | null;
    big: bigint;
    blob: Uint8Array | null;
    created_at: string;
  };
};
const rows1: RowsRow | null = null! as Out<typeof rows>;
const rows2: Out<typeof rows> = null! as RowsRow | null;

// ---------------------------------------------------------------------------
// 4. Aggregates, ungrouped and grouped, with FILTER and a window function
// ---------------------------------------------------------------------------
import aggPlain from "./agg_plain.sql";
type AggPlainRow = {
  n: bigint;
  total: bigint | null;
  mean: string | null;
  latest: string | null;
  titles: string | null;
  all_viewed: boolean | null;
  published: bigint;
};
const aggPlain1: AggPlainRow = null! as Out<typeof aggPlain>;
const aggPlain2: Out<typeof aggPlain> = null! as AggPlainRow;
// A statement without parameters takes no second argument.
declare const client: Client;
const db = reylo(client);

/** What a query takes and what it returns, by its Standard Query types. */
type Out<Q extends { readonly "~standard": { readonly types?: { readonly output: unknown } | undefined } }> = NonNullable<Q["~standard"]["types"]>["output"];
const aggPlain3: Promise<AggPlainRow> = db.run(aggPlain);
// Right throughout: an ungrouped aggregate is exactly one row (`one`), count and
// `count(*) filter (...)` are never NULL, every other aggregate is NULL over an empty set,
// sum(int4) is int8, a BigInt, and avg(int4) is numeric, its text (src/values.ts).

import aggGrouped from "./agg_grouped.sql";
type AggGroupedRow = {
  user_id: number;
  n: bigint;
  // A GROUP BY group is never empty and `views` is NOT NULL, so this sum cannot be NULL.
  total: bigint;
  viewed: bigint;
  groups: bigint;
};
const aggGrouped1: AggGroupedRow[] = null! as Out<typeof aggGrouped>;
const aggGrouped2: Out<typeof aggGrouped> = null! as AggGroupedRow[];
// Right otherwise: `many` for a GROUP BY that no unique key pins, and `count(*) over ()` is a
// non-null int8.

// ---------------------------------------------------------------------------
// 5. WITH: plain, joined, recursive, data-modifying
// ---------------------------------------------------------------------------
import ctePlain from "./cte_plain.sql";
type CtePlainRow = {
  id: number;
  title: string;
  body: string | null;
  // The CTE's own `where published_at is not null` proves it.
  published_at: string;
};
const ctePlain1: CtePlainRow[] = null! as Out<typeof ctePlain>;
const ctePlain2: Out<typeof ctePlain> = null! as CtePlainRow[];
// Right otherwise: the column types and the catalog NOT NULL survive the CTE.

import cteJoin from "./cte_join.sql";
type CteJoinRow = { id: number; name: string; title: string };
const cteJoin1: CteJoinRow[] = null! as Out<typeof cteJoin>;
const cteJoin2: Out<typeof cteJoin> = null! as CteJoinRow[];
// Right: `many`, because the unique key pins the user but not the joined CTE rows.

import cteRecursive from "./cte_recursive.sql";
// `select 1 union all select n + 1 from counter where n < 5` is never NULL: the recursive
// query's columns are settled as a fixed point of its own arms.
type CteRecursiveRow = { n: number };
const cteRecursive1: CteRecursiveRow[] = null! as Out<typeof cteRecursive>;
const cteRecursive2: Out<typeof cteRecursive> = null! as CteRecursiveRow[];

import cteDml from "./cte_dml.sql";
import type { Params as CteDmlParams } from "./cte_dml.sql";
type CteDmlRow = { id: number; title: string; views: number };
// `one`: the WITH query inserts exactly one VALUES row and the outer select reads it with no
// WHERE, so the statement returns that row, like the bare `insert ... returning` of param_insert.
const cteDml1: CteDmlRow = null! as Out<typeof cteDml>;
const cteDml2: Out<typeof cteDml> = null! as CteDmlRow;
const cteDml3: { uid: number; title: string } = null! as CteDmlParams;
const cteDml4: CteDmlParams = null! as { uid: number; title: string };

// ---------------------------------------------------------------------------
// 6. DECLARE: a cursor statement and a DO block
// ---------------------------------------------------------------------------
// Neither is a statement reylo types, and the engine says so on the statement (reylo10, which
// says that a typed file holds one SELECT, INSERT, UPDATE, DELETE or MERGE statement and how to
// leave a migration out of the type check) rather than handing back `unknown` in silence. A mapper error stops the type check, so the two files live in
// `untyped/`, a project of their own whose check must fail with exactly those two errors.

// ---------------------------------------------------------------------------
// 7. Function calls
// ---------------------------------------------------------------------------
import fnScalar from "./fn_scalar.sql";
type FnScalarRow = {
  greeting: string;
  strict_greeting: string | null;
  doubled: number | null;
  email_or: string;
  not_ada: string | null;
  // now() and gen_random_uuid() never return NULL.
  ts: string;
  fresh: string;
  lowered: string | null;
};
const fnScalar1: FnScalarRow | null = null! as Out<typeof fnScalar>;
const fnScalar2: Out<typeof fnScalar> = null! as FnScalarRow | null;
// Right: a SQL function's result is what its body gives for its arguments, a STRICT function with a
// nullable argument really can return NULL, coalesce with a non-null constant is non-null, and
// nullif and lower(nullable) are nullable.

import fnSetof from "./fn_setof.sql";
// The function's body is SQL, so each column is as nullable as the one the body selects.
type FnSetofRow = {
  id: number;
  user_id: number;
  title: string;
  body: string | null;
  published_at: string | null;
  views: number;
};
const fnSetof1: FnSetofRow[] = null! as Out<typeof fnSetof>;
const fnSetof2: Out<typeof fnSetof> = null! as FnSetofRow[];

import fnTable from "./fn_table.sql";
type FnTableRow = { user_id: number; n: bigint };
const fnTable1: FnTableRow[] = null! as Out<typeof fnTable>;
const fnTable2: Out<typeof fnTable> = null! as FnTableRow[];
// Right: the body selects a NOT NULL column and count(*), and int/bigint map to number/bigint.

import fnSrf from "./fn_srf.sql";
type FnSrfRow = { id: number; k: Json };
const fnSrf1: FnSrfRow[] = null! as Out<typeof fnSrf>;
const fnSrf2: Out<typeof fnSrf> = null! as FnSrfRow[];
// Right, and the best reason string in the lab: a set-returning function in the select list
// makes the row count `many` even though the WHERE pins the primary key
// ("the set-returning function jsonb_path_query returns a row per value, and none for an
// empty set"). `jsonb` is `Json`, any JSON value.

// ---------------------------------------------------------------------------
// 8. The column types, plain
// ---------------------------------------------------------------------------
import columns from "./columns.sql";
type ColumnsRow = {
  id: number;
  uid: string;
  name: string;
  email: string | null;
  slug: string;
  role: "admin" | "member";
  tags: (string | null)[];
  meta: Json;
  score: string | null;
  big: bigint;
  blob: Uint8Array | null;
  created_at: string;
};
const columns1: ColumnsRow[] = null! as Out<typeof columns>;
const columns2: Out<typeof columns> = null! as ColumnsRow[];
// Right throughout: the enum becomes its label union, the domain over text becomes the base
// type with the column's NOT NULL, uuid, timestamptz and numeric are text and int8 a BigInt
// (src/values.ts), bytea is Uint8Array, text[] is (string | null)[], jsonb is Json.

// ---------------------------------------------------------------------------
// 9. Nullability through joins
// ---------------------------------------------------------------------------
import joinLeft from "./join_left.sql";
type JoinLeftRow = { id: number; name: string; post_id: number | null; title: string | null; views: number | null };
const joinLeft1: JoinLeftRow[] = null! as Out<typeof joinLeft>;
const joinLeft2: Out<typeof joinLeft> = null! as JoinLeftRow[];

import joinRight from "./join_right.sql";
type JoinRightRow = { id: number | null; name: string | null; post_id: number; title: string; views: number };
const joinRight1: JoinRightRow[] = null! as Out<typeof joinRight>;
const joinRight2: Out<typeof joinRight> = null! as JoinRightRow[];

import joinFull from "./join_full.sql";
type JoinFullRow = { id: number | null; name: string | null; post_id: number | null; title: string | null; views: number | null };
const joinFull1: JoinFullRow[] = null! as Out<typeof joinFull>;
const joinFull2: Out<typeof joinFull> = null! as JoinFullRow[];
// Right: LEFT makes the right side nullable, RIGHT flips it, FULL makes both sides nullable.

import joinNotNull from "./join_notnull.sql";
type JoinNotNullRow = {
  id: number;
  name: string;
  // `where p.id is not null` on the null-supplying side of a LEFT JOIN proves the row matched,
  // so every p column keeps its catalog nullability.
  post_id: number;
  title: string;
  views: number;
};
const joinNotNull1: JoinNotNullRow[] = null! as Out<typeof joinNotNull>;
const joinNotNull2: Out<typeof joinNotNull> = null! as JoinNotNullRow[];

// ---------------------------------------------------------------------------
// 10. Parameters in every position
// ---------------------------------------------------------------------------
import paramWhere from "./param_where.sql";
import type { Params as ParamWhereParams } from "./param_where.sql";
const paramWhere1: { id: number; name: string } | null = null! as Out<typeof paramWhere>;
const paramWhere2: Out<typeof paramWhere> = null! as { id: number; name: string } | null;
const paramWhere3: { id: number } = null! as ParamWhereParams;
const paramWhere4: ParamWhereParams = null! as { id: number };

import paramAny from "./param_any.sql";
import type { Params as ParamAnyParams } from "./param_any.sql";
const paramAny1: { id: number; name: string }[] = null! as Out<typeof paramAny>;
const paramAny2: Out<typeof paramAny> = null! as { id: number; name: string }[];
const paramAny3: { names: string[] } = null! as ParamAnyParams;
const paramAny4: ParamAnyParams = null! as { names: string[] };
// Right: `= any(:names)` types the parameter as the array of the column's type, whose elements
// take no NULL, which would match nothing.

import paramLimit from "./param_limit.sql";
import type { Params as ParamLimitParams } from "./param_limit.sql";
const paramLimit1: { id: number; name: string }[] = null! as Out<typeof paramLimit>;
const paramLimit2: Out<typeof paramLimit> = null! as { id: number; name: string }[];
// Postgres types a LIMIT placeholder as int8. The `bigint` representation is about how a driver
// DECODES a column; on the way in every driver takes a number, a bigint or a string.
const paramLimit3: { n: number | bigint | string } = null! as ParamLimitParams;
const paramLimit4: ParamLimitParams = null! as { n: number | bigint | string };

import paramInsert from "./param_insert.sql";
import type { Params as ParamInsertParams } from "./param_insert.sql";
const paramInsert1: { id: number; name: string; slug: string } = null! as Out<typeof paramInsert>;
const paramInsert2: Out<typeof paramInsert> = null! as { id: number; name: string; slug: string };
const paramInsert3: { a: string; b: string } = null! as ParamInsertParams;
const paramInsert4: ParamInsertParams = null! as { a: string; b: string };
// Right: a one-row INSERT ... RETURNING is `one`, the RETURNING columns keep the table's NOT
// NULL, and the domain-typed parameter :b is the base type.

import paramExpr from "./param_expr.sql";
import type { Params as ParamExprParams } from "./param_expr.sql";
type ParamExprRow = {
  // The parameter's own type is `number`, which cannot be null, so the cast of it cannot be.
  x: number;
  y: string;
};
const paramExpr1: ParamExprRow = null! as Out<typeof paramExpr>;
const paramExpr2: Out<typeof paramExpr> = null! as ParamExprRow;
const paramExpr3: { x: number; y?: string | null } = null! as ParamExprParams;
const paramExpr4: ParamExprParams = null! as { x: number; y?: string | null };
// Right otherwise: `:x::int` is a number, `coalesce(:y::nullable(text), 'd')` types :y as text the
// caller may pass as null or leave out and the column as non-null, and a FROM-less select is
// exactly one row.

import paramNull from "./param_null.sql";
import type { Params as ParamNullParams } from "./param_null.sql";
type ParamNullParamsType = { email?: string | null; name: string; role?: "admin" | "member" | null };
const paramNull1: { id: number; email: string | null }[] = null! as Out<typeof paramNull>;
const paramNull2: Out<typeof paramNull> = null! as { id: number; email: string | null }[];
const paramNull3: ParamNullParamsType = null! as ParamNullParams;
const paramNull4: ParamNullParams = null! as ParamNullParamsType;
// Right: a parameter may be null, and left out, where the statement lets it be, and nowhere else.
// :email is written whole and bare to a nullable column; :role is cast to nullable(…) in the WITH
// that selects it once; :name fills a NOT NULL column. A coalesce or a test for null of :role
// alone would not make it nullable.

import paramPositional from "./param_positional.sql";
import type { Params as ParamPositionalParams } from "./param_positional.sql";
const paramPositional1: { b: string; a: number } = null! as Out<typeof paramPositional>;
const paramPositional2: Out<typeof paramPositional> = null! as { b: string; a: number };
const paramPositional3: { 1: number; 2: string } = null! as ParamPositionalParams;
const paramPositional4: ParamPositionalParams = null! as { 1: number; 2: string };
// Right: a positional parameter's key is its number, and each binds by number whatever order the
// statement names them in: $2 is the text, $1 the integer.

// ---------------------------------------------------------------------------
// 11. Views
// ---------------------------------------------------------------------------
import views from "./views.sql";
type ViewsRow = {
  // pg_attribute carries no NOT NULL for a view's columns. The engine reads the view's own
  // SELECT: id and name come from NOT NULL columns, email does not, count() is never NULL, and
  // max() over a LEFT JOIN's far side can be.
  id: number;
  name: string;
  email: string | null;
  posts: bigint;
  last_at: string | null;
};
const views1: ViewsRow[] = null! as Out<typeof views>;
const views2: Out<typeof views> = null! as ViewsRow[];

// ---------------------------------------------------------------------------
// 12. Casts
// ---------------------------------------------------------------------------
import casts from "./casts.sql";
import type { Params as CastsParams } from "./casts.sql";
type CastsRow = {
  // The server types a cast; its nullability is its argument's, for a built-in target no user
  // cast function reaches.
  id_text: string;
  short_name: string;
  score_int: number | null;
  big_num: string;
  day: string;
  since: string;
  k: number | null;
  nothing: number | null;
};
const casts1: CastsRow | null = null! as Out<typeof casts>;
const casts2: Out<typeof casts> = null! as CastsRow | null;
// A cast types its parameter: `:since::timestamptz` takes the text that names its zone, as run returns it.
const casts3: { since: string; id: number } = null! as CastsParams;
const casts4: CastsParams = null! as { since: string; id: number };

// ---------------------------------------------------------------------------
// 13. Types no driver parses
// ---------------------------------------------------------------------------
import types from "./types.sql";
type TypesRow = {
  id: number;
  // A range is an object of its bounds, and a composite of its fields. Network addresses, money,
  // bit strings, xml and tsvector arrive as the text Postgres prints. An enum array is parsed, and
  // its elements are the labels.
  span: { empty: true } | { lower?: number; upper?: number; bounds: "[)" | "[]" | "(]" | "()" };
  during: { empty: true } | { lower?: string; upper?: string; bounds: "[)" | "[]" | "(]" | "()" } | null;
  addr: string;
  price: string | null;
  bits: string | null;
  doc: string | null;
  search: string | null;
  pair: { a: number | null; b: string | null } | null;
  roles: ("admin" | "member" | null)[];
};
const types1: TypesRow | null = null! as Out<typeof types>;
const types2: Out<typeof types> = null! as TypesRow | null;

// ---------------------------------------------------------------------------
// 14. Commands: a statement of another kind, typed from the server's describe
// ---------------------------------------------------------------------------
import commandDo from "./command_do.sql";
import commandExplain from "./command_explain.sql";
import type { Params as CommandExplainParams } from "./command_explain.sql";
// A command that returns no rows resolves to nothing.
const commandDo1: void = null! as Out<typeof commandDo>;
const commandDo2: Out<typeof commandDo> = null! as void;
// One that returns rows has the server's columns, each nullable: nothing says where they come from.
type CommandExplainRow = { "QUERY PLAN": string | null };
const commandExplain1: CommandExplainRow[] = null! as Out<typeof commandExplain>;
const commandExplain2: Out<typeof commandExplain> = null! as CommandExplainRow[];
// EXPLAIN is one of the commands Postgres binds parameters in.
const commandExplain3: { id: number } = null! as CommandExplainParams;
const commandExplain4: CommandExplainParams = null! as { id: number };
