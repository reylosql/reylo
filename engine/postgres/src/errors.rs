//! The errors a Postgres statement may raise, where it runs only the server's own code
//! ([`reylo_engine_core::errors`]): one catalog query says whether anything the statement sets
//! off is a user's or an extension's code, and else which constraints, tables, columns and domains
//! each constraint error may name.

use crate::analyze;
use crate::cardinality::{by_relation, relation, relation_named, RelationQuery, ATTRIBUTE_FUNCTIONS_QUERY, COLUMNS_QUERY, FUNCTIONS_QUERY};
use crate::host::Host;
use reylo_engine_core::api::{Analysis, DbError, Scope};
use reylo_engine_core::errors::Errors;
use reylo_engine_core::host::Lazy;
use serde_json::{json, Value};

/// The comparisons a statement makes without writing their operators: a `CASE x WHEN`, a `USING`
/// or a natural join, a `BETWEEN`, `DISTINCT`, `GROUP BY` and `ORDER BY`.
const IMPLICIT_OPERATORS: [&str; 6] = ["=", "<>", "<", "<=", ">", ">="];

/// The server's functions that run SQL they are given as text, which may call anything.
const RUNS_SQL: [&str; 16] = [
    "query_to_xml",
    "query_to_xmlschema",
    "query_to_xml_and_xmlschema",
    "cursor_to_xml",
    "cursor_to_xmlschema",
    "table_to_xml",
    "table_to_xmlschema",
    "table_to_xml_and_xmlschema",
    "schema_to_xml",
    "schema_to_xmlschema",
    "schema_to_xml_and_xmlschema",
    "database_to_xml",
    "database_to_xmlschema",
    "database_to_xml_and_xmlschema",
    "ts_stat",
    "ts_rewrite",
];

/// The oid of the system catalog `$name`, as `pg_depend` names a class.
macro_rules! catalog {
    ($name:literal) => {
        concat!("'pg_catalog.", $name, "'::pg_catalog.regclass::pg_catalog.oid")
    };
}

use crate::pgtypes::array_in;

/// A join of each stored expression `t.tree` to `m.found`, the oid of each function it calls.
macro_rules! calls_of {
    () => {
        "CROSS JOIN LATERAL pg_catalog.regexp_matches(t.tree, ':(?:funcid|opfuncid|aggfnoid|winfnoid) ([0-9]+)'::pg_catalog.text, 'g'::pg_catalog.text) AS m(found)"
    };
}

/// The name of the relation of oid `$oid`, as text.
macro_rules! relname {
    ($oid:literal) => {
        concat!("(SELECT c.relname::pg_catalog.text FROM pg_catalog.pg_class c WHERE c.oid OPERATOR(pg_catalog.=) ", $oid, ")")
    };
}

/// Whether the type `$t` runs a user's or an extension's code of its own as it is read or written:
/// a base type, a range or a composite with an input function that is not an array's.
macro_rules! own_io {
    ($t:literal) => {
        concat!(
            "(", $t, ".oid OPERATOR(pg_catalog.>=) '16384'::pg_catalog.oid AND ", $t, ".typtype OPERATOR(pg_catalog.=) ANY ('{b,r,m,c}'::pg_catalog.\"char\"[]) \
            AND ", $t, ".typinput::pg_catalog.oid OPERATOR(pg_catalog.<>) ", array_in!(), ")"
        )
    };
}

/// The types beside the type `t` that say whether its input and output run code: its element `e`,
/// its base `b`, and its base's element `f`, each read by its oid, for [`coded!`].
macro_rules! coded_from {
    () => {
        "LEFT JOIN pg_catalog.pg_type e ON e.oid OPERATOR(pg_catalog.=) t.typelem LEFT JOIN pg_catalog.pg_type b ON b.oid OPERATOR(pg_catalog.=) t.typbasetype \
        LEFT JOIN pg_catalog.pg_type f ON f.oid OPERATOR(pg_catalog.=) b.typelem"
    };
}

/// Whether the type `t`'s input and output may run a user's or an extension's code: its own
/// ([`own_io!`]), an array's element's, or a domain's base's, a domain over a domain always.
macro_rules! coded {
    () => {
        concat!(
            "(", own_io!("t"), " OR (t.typinput::pg_catalog.oid OPERATOR(pg_catalog.=) ", array_in!(), " AND ", own_io!("e"), ") \
            OR (t.typtype OPERATOR(pg_catalog.=) 'd'::pg_catalog.\"char\" AND (", own_io!("b"), " OR b.typtype OPERATOR(pg_catalog.=) 'd'::pg_catalog.\"char\" \
              OR (b.typinput::pg_catalog.oid OPERATOR(pg_catalog.=) ", array_in!(), " AND ", own_io!("f"), "))))"
        )
    };
}

/// The relation a query asks of, as `named(oid)`.
macro_rules! named {
    () => {
        concat!("named(oid) AS (SELECT c.oid FROM ", relation!("x"), " JOIN pg_catalog.pg_class c ON c.oid OPERATOR(pg_catalog.=) ", relation_named!("x.name"), ")")
    };
}

/// The relations the relation `$of` reaches as it is read or written: its partitions and
/// inheritance children, and the relations a view (not a materialized one) reads. Each is read
/// from the relation outward, through an index, however many views the database holds.
macro_rules! edges {
    ($of:literal) => {
        concat!(
            "SELECT h.inhrelid FROM pg_catalog.pg_inherits h WHERE h.inhparent OPERATOR(pg_catalog.=) ", $of, " \
            UNION ALL SELECT d.refobjid FROM pg_catalog.pg_rewrite q \
              JOIN pg_catalog.pg_class v ON v.oid OPERATOR(pg_catalog.=) q.ev_class JOIN pg_catalog.pg_depend d \
              ON d.classid OPERATOR(pg_catalog.=) ", catalog!("pg_rewrite"), " AND d.objid OPERATOR(pg_catalog.=) q.oid \
              AND d.refclassid OPERATOR(pg_catalog.=) ", catalog!("pg_class"), " AND d.refobjid OPERATOR(pg_catalog.<>) q.ev_class \
              WHERE q.ev_class OPERATOR(pg_catalog.=) ", $of, " AND q.rulename OPERATOR(pg_catalog.=) '_RETURN'::pg_catalog.name AND v.relkind OPERATOR(pg_catalog.=) 'v'::pg_catalog.\"char\""
        )
    };
}

/// The relations a read reaches, `r(oid)`, from `named`: along [`edges!`], and to those its policies
/// read.
macro_rules! read_relations {
    () => {
        concat!(
            "r(oid) AS (SELECT n.oid FROM named n UNION SELECT e.child FROM r CROSS JOIN LATERAL (", edges!("r.oid"), " \
              UNION ALL SELECT d.refobjid FROM pg_catalog.pg_policy y JOIN pg_catalog.pg_depend d \
                ON d.classid OPERATOR(pg_catalog.=) ", catalog!("pg_policy"), " AND d.objid OPERATOR(pg_catalog.=) y.oid \
                AND d.refclassid OPERATOR(pg_catalog.=) ", catalog!("pg_class"), " AND d.refobjid OPERATOR(pg_catalog.<>) y.polrelid \
                WHERE y.polrelid OPERATOR(pg_catalog.=) r.oid) AS e(child))"
        )
    };
}

/// Equal to one of the oids the CTE `$of` holds. The planner takes a CTE that walks to hold hundreds
/// of rows and reads a whole catalog to join it, where an array it looks up through an index.
macro_rules! among {
    ($of:literal) => {
        concat!("OPERATOR(pg_catalog.=) ANY (ARRAY(SELECT z.oid FROM ", $of, " z))")
    };
}

/// The domains a query reads, `dom(oid)`: those `$from` selects, and each domain one is over.
macro_rules! domains {
    ($from:expr) => {
        concat!(
            "dom(oid) AS (", $from, " UNION SELECT t.typbasetype FROM dom JOIN pg_catalog.pg_type t ON t.oid OPERATOR(pg_catalog.=) dom.oid \
              JOIN pg_catalog.pg_type b ON b.oid OPERATOR(pg_catalog.=) t.typbasetype WHERE b.typtype OPERATOR(pg_catalog.=) 'd'::pg_catalog.\"char\")"
        )
    };
}

/// The types present, `present(oid)`: those `$from` selects, a preferred type of a user's, one an
/// implicit cast converts to, and what each is built of.
macro_rules! present {
    ($from:expr) => {
        concat!(
            "present(oid) AS (", $from, " \
              UNION SELECT t.oid FROM pg_catalog.pg_type t WHERE t.oid OPERATOR(pg_catalog.>=) '16384'::pg_catalog.oid AND t.typispreferred \
              UNION SELECT c.casttarget FROM pg_catalog.pg_cast c WHERE c.castcontext OPERATOR(pg_catalog.=) 'i'::pg_catalog.\"char\" AND c.casttarget OPERATOR(pg_catalog.>=) '16384'::pg_catalog.oid \
              UNION SELECT y.oid FROM present p JOIN pg_catalog.pg_type t ON t.oid OPERATOR(pg_catalog.=) p.oid CROSS JOIN LATERAL ( \
                SELECT t.typbasetype UNION ALL SELECT t.typelem UNION ALL SELECT t.typarray \
                UNION ALL SELECT a.atttypid FROM pg_catalog.pg_attribute a WHERE a.attrelid OPERATOR(pg_catalog.=) t.typrelid AND a.attnum OPERATOR(pg_catalog.>) 0 AND NOT a.attisdropped \
                UNION ALL SELECT g.rngsubtype FROM pg_catalog.pg_range g WHERE g.rngtypid OPERATOR(pg_catalog.=) t.oid) AS y(oid) WHERE y.oid OPERATOR(pg_catalog.<>) '0'::pg_catalog.oid)"
        )
    };
}

/// The types of the columns of the relations `$of` holds, and each one's row type, for [`present!`].
macro_rules! present_of {
    ($of:literal) => {
        concat!(
            "SELECT a.atttypid FROM pg_catalog.pg_attribute a WHERE a.attrelid ", among!($of), " AND a.attnum OPERATOR(pg_catalog.>) 0 AND NOT a.attisdropped \
            UNION SELECT c.reltype FROM pg_catalog.pg_class c WHERE c.oid ", among!($of)
        )
    };
}

/// The stored expressions a query's subject runs, `trees(tree)`: those `$from` selects, and the
/// argument defaults of each function one calls; and each function they call, `reached(oid)`.
macro_rules! trees {
    ($from:expr) => {
        concat!(
            "trees(tree) AS (", $from, " \
              UNION SELECT p.proargdefaults::pg_catalog.text FROM trees t ", calls_of!(), " JOIN pg_catalog.pg_proc p ON p.oid OPERATOR(pg_catalog.=) (m.found[1])::pg_catalog.oid WHERE p.proargdefaults IS NOT NULL), \
            reached(oid) AS (SELECT DISTINCT (m.found[1])::pg_catalog.oid FROM trees t ", calls_of!(), ")"
        )
    };
}

/// The stored expressions of the views and the policies among the relations `r`, for [`trees!`].
macro_rules! read_trees {
    () => {
        concat!(
            "SELECT q.ev_action::pg_catalog.text FROM pg_catalog.pg_rewrite q JOIN pg_catalog.pg_class v ON v.oid OPERATOR(pg_catalog.=) q.ev_class \
              WHERE q.ev_class ", among!("r"), " AND q.rulename OPERATOR(pg_catalog.=) '_RETURN'::pg_catalog.name AND v.relkind OPERATOR(pg_catalog.=) 'v'::pg_catalog.\"char\" \
            UNION SELECT y.polqual::pg_catalog.text FROM pg_catalog.pg_policy y WHERE y.polrelid ", among!("r")
        )
    };
}

/// One `('open', 'depends on', its oid)` for each function, operator, operator class and operator
/// family of a user's or an extension's that an object `$from` selects depends on: rows of a
/// catalog's oid, an object's, and whether its operator classes and families alone count.
macro_rules! depends_on {
    ($from:expr) => {
        concat!(
            "SELECT 'open'::pg_catalog.text, 'depends on'::pg_catalog.text, pg_catalog.textin(pg_catalog.oidout(d.refobjid)), \
              CASE WHEN d.refclassid OPERATOR(pg_catalog.=) ANY (ARRAY[", catalog!("pg_opclass"), ", ", catalog!("pg_opfamily"), "]) \
                OR NOT EXISTS (SELECT 1 FROM pg_catalog.pg_proc p WHERE p.provolatile OPERATOR(pg_catalog.=) 'v'::pg_catalog.\"char\" AND ( \
                  (d.refclassid OPERATOR(pg_catalog.=) ", catalog!("pg_proc"), " AND p.oid OPERATOR(pg_catalog.=) d.refobjid) \
                  OR (d.refclassid OPERATOR(pg_catalog.=) ", catalog!("pg_operator"), " AND p.oid OPERATOR(pg_catalog.=) (SELECT o.oprcode::pg_catalog.oid FROM pg_catalog.pg_operator o WHERE o.oid OPERATOR(pg_catalog.=) d.refobjid)))) \
                THEN 'reads'::pg_catalog.text END \
              FROM (", $from, ") AS x(classid, objid, classes) JOIN pg_catalog.pg_depend d ON d.classid OPERATOR(pg_catalog.=) x.classid AND d.objid OPERATOR(pg_catalog.=) x.objid \
              WHERE d.refobjid OPERATOR(pg_catalog.>=) '16384'::pg_catalog.oid AND (d.refclassid OPERATOR(pg_catalog.=) ANY (ARRAY[", catalog!("pg_opclass"), ", ", catalog!("pg_opfamily"), "]) \
                OR (NOT x.classes AND d.refclassid OPERATOR(pg_catalog.=) ANY (ARRAY[", catalog!("pg_proc"), ", ", catalog!("pg_operator"), "])))"
        )
    };
}

/// What a read of the relations `$of` holds depends on, for [`depends_on!`]: the operator classes
/// of each one and its indexes, its policies, and a view's statement.
macro_rules! read_dependers {
    ($of:literal) => {
        concat!(
            "SELECT ", catalog!("pg_class"), ", z.oid, true FROM ", $of, " z \
            UNION ALL SELECT ", catalog!("pg_class"), ", i.indexrelid, true FROM pg_catalog.pg_index i WHERE i.indrelid ", among!($of), " \
            UNION ALL SELECT ", catalog!("pg_policy"), ", p.oid, false FROM pg_catalog.pg_policy p WHERE p.polrelid ", among!($of), " \
            UNION ALL SELECT ", catalog!("pg_rewrite"), ", q.oid, false FROM pg_catalog.pg_rewrite q \
              JOIN pg_catalog.pg_class c ON c.oid OPERATOR(pg_catalog.=) q.ev_class WHERE q.ev_class ", among!($of), " AND c.relkind OPERATOR(pg_catalog.<>) 'm'::pg_catalog.\"char\""
        )
    };
}

/// One `('open', …)` for each foreign table among the relations `$of` holds, and for each type of
/// their columns whose input and output run code ([`coded!`]).
macro_rules! open_relations {
    ($of:literal) => {
        concat!(
            "SELECT 'open'::pg_catalog.text, 'foreign table'::pg_catalog.text, c.relname::pg_catalog.text, NULL::pg_catalog.text FROM pg_catalog.pg_class c \
              WHERE c.oid ", among!($of), " AND c.relkind OPERATOR(pg_catalog.=) 'f'::pg_catalog.\"char\" \
            UNION ALL SELECT 'open', 'column type', t.typname::pg_catalog.text, 'reads' FROM pg_catalog.pg_attribute a \
              JOIN pg_catalog.pg_type t ON t.oid OPERATOR(pg_catalog.=) a.atttypid ", coded_from!(), " \
              WHERE a.attrelid ", among!($of), " AND a.attnum OPERATOR(pg_catalog.>) 0 AND NOT a.attisdropped AND ", coded!()
        )
    };
}

/// The names an error of a domain among `dom` may carry, its own and its constraints'.
macro_rules! domain_names {
    () => {
        concat!("SELECT 'name'::pg_catalog.text, '23502'::pg_catalog.text, 'dataType'::pg_catalog.text, t.typname::pg_catalog.text FROM pg_catalog.pg_type t WHERE t.oid ", among!("dom"), " AND t.typnotnull \
        UNION ALL SELECT 'name', '23514', 'constraint', k.conname::pg_catalog.text FROM pg_catalog.pg_constraint k WHERE k.oid ", among!("cons"), " AND k.contype OPERATOR(pg_catalog.=) 'c'::pg_catalog.\"char\" \
        UNION ALL SELECT 'name', '23514', 'dataType', t.typname::pg_catalog.text FROM pg_catalog.pg_type t WHERE t.oid ", among!("dom"))
    };
}

/// What every query of these ends in: the server's version where it is newer than the engine
/// knows, the casts of a user's or an extension's the types `present` may take, those types, and
/// what the expressions `trees` run ([`trees!`]).
macro_rules! rest {
    () => {
        "SELECT 'open'::pg_catalog.text, 'a server newer than 19'::pg_catalog.text, NULL::pg_catalog.text, NULL::pg_catalog.text \
          WHERE pg_catalog.to_number(pg_catalog.current_setting('server_version_num'::pg_catalog.text), '999999'::pg_catalog.text) OPERATOR(pg_catalog.>=) '200000'::pg_catalog.numeric \
        UNION ALL SELECT 'open', 'cast', pg_catalog.textin(pg_catalog.oidout(c.oid)), \
            CASE WHEN (SELECT p.provolatile FROM pg_catalog.pg_proc p WHERE p.oid OPERATOR(pg_catalog.=) c.castfunc) OPERATOR(pg_catalog.<>) 'v'::pg_catalog.\"char\" THEN 'reads'::pg_catalog.text END FROM pg_catalog.pg_cast c \
          WHERE c.oid OPERATOR(pg_catalog.>=) '16384'::pg_catalog.oid AND c.castmethod OPERATOR(pg_catalog.=) 'f'::pg_catalog.\"char\" \
          AND ((c.castsource OPERATOR(pg_catalog.<) '16384'::pg_catalog.oid AND c.casttarget OPERATOR(pg_catalog.<) '16384'::pg_catalog.oid) \
            OR c.castsource OPERATOR(pg_catalog.=) ANY (ARRAY(SELECT z.oid FROM present z)) OR c.casttarget OPERATOR(pg_catalog.=) ANY (ARRAY(SELECT z.oid FROM present z))) \
        UNION ALL SELECT 'present', pg_catalog.textin(pg_catalog.oidout(p.oid)), NULL, NULL FROM present p WHERE p.oid OPERATOR(pg_catalog.>=) '16384'::pg_catalog.oid \
        UNION ALL SELECT DISTINCT 'runs', p.proname::pg_catalog.text, CASE WHEN p.oid OPERATOR(pg_catalog.<) '16384'::pg_catalog.oid THEN 'built in'::pg_catalog.text END, \
            CASE WHEN p.provolatile OPERATOR(pg_catalog.=) 's'::pg_catalog.\"char\" THEN 'stable'::pg_catalog.text END FROM reached \
          JOIN pg_catalog.pg_proc p ON p.oid OPERATOR(pg_catalog.=) reached.oid \
          WHERE p.provolatile OPERATOR(pg_catalog.=) 'v'::pg_catalog.\"char\" \
            OR (p.provolatile OPERATOR(pg_catalog.=) 's'::pg_catalog.\"char\" AND p.oid OPERATOR(pg_catalog.<) '16384'::pg_catalog.oid) OR EXISTS (SELECT 1 FROM pg_catalog.pg_aggregate a JOIN pg_catalog.pg_proc f \
            ON f.oid OPERATOR(pg_catalog.=) ANY (ARRAY[a.aggtransfn::pg_catalog.oid, a.aggfinalfn::pg_catalog.oid, a.aggcombinefn::pg_catalog.oid, a.aggmtransfn::pg_catalog.oid, a.aggminvtransfn::pg_catalog.oid, a.aggmfinalfn::pg_catalog.oid]) \
            WHERE a.aggfnoid::pg_catalog.oid OPERATOR(pg_catalog.=) p.oid AND f.provolatile OPERATOR(pg_catalog.=) 'v'::pg_catalog.\"char\") \
        UNION ALL SELECT DISTINCT 'calls', p.proname::pg_catalog.text, NULL, NULL FROM reached \
          JOIN pg_catalog.pg_proc p ON p.oid OPERATOR(pg_catalog.=) reached.oid \
          WHERE p.oid OPERATOR(pg_catalog.>=) '16384'::pg_catalog.oid AND p.provolatile OPERATOR(pg_catalog.<>) 'v'::pg_catalog.\"char\" \
        UNION ALL SELECT 'locks', NULL, NULL, NULL WHERE EXISTS (SELECT 1 FROM trees t WHERE t.tree OPERATOR(pg_catalog.~) ':rowMarks [(]'::pg_catalog.text)"
    };
}

/// What a statement sets off and the names its errors may carry, in three queries asked together
/// ([`Request`]): this one of each relation it reads, [`WRITE_ERRORS_QUERY`] of each it writes, and
/// [`NAMED_ERRORS_QUERY`] of the functions and types it names. What the catalog says of them together
/// is what it says of each, so a relation another statement asked of is not asked again, and each
/// query reads the catalog's indexes for what it is asked of alone. One row `('open', why)`
/// for each thing the statement may set off that a user or an extension wrote (an object with an
/// oid of 16384 or more, the first a user's database gives), and one `('name', code, field, name)`
/// for each name an error may carry.
///
/// A trigger a partition copies from its parent's is internal on Postgres 14 and earlier, and still
/// runs, so it counts as the parent's does; a domain counts in an array column's element too.
/// What a write reaches: the written relation, its partitions and inheritance children, a
/// view's base relations, and, where the write may change a key, the tables a foreign key's action writes in turn. What a read
/// reaches: the read relation, its partitions and inheritance children, whose indexes a scan of
/// the parent may use, and, through views, the relations they read. Code runs there in a
/// trigger or a rule; in a default, a generated column, a check, an index's expression, a
/// partition key, a domain's default or check or a policy, which `pg_depend` ties to the functions
/// and operators they call; in the operator class of an index or a partition key, on a read too,
/// since a scan of the index or the pruning of the partitions calls it; in a type's input and output; across a foreign table; in a user's or an
/// extension's function of a name the statement calls, whatever it takes, since a literal or a
/// parameter of no type takes the type of the one function there is; and in a user's or an
/// extension's operator or cast of the statement, where each type of a user's it takes is present.
/// An operator also opens it where an argument of no type may take a type that is not present: a
/// prefix operator, or one where the server has no operator of the name taking the other
/// argument's type on both sides (`text` where neither type is present), which Postgres would pick
/// first. Present is
/// a column's type, a row type, a type the statement names or a function it calls returns, a
/// preferred type or one a built-in type casts to implicitly, and what those are built of (a
/// domain's base, an array's element and its array, a composite's fields, a range's subtype).
/// A server newer than 19 may raise a code the run time's list lacks (its list is 19's). An `open` row's last column is
/// `reads` where what it finds cannot write ([`read_only`]): a type's input and output, or a function
/// that is not volatile. One row `('present', oid)` for
/// each type of a user's present, which [`OPERATORS_QUERY`] takes. The stored expressions the
/// statement runs (`trees`) are those of the views and the policies it reaches, a written relation's
/// `WITH CHECK` among them, and the argument defaults of each function it calls and of each
/// one of them calls in turn, which Postgres puts in place of an argument a call leaves out as it
/// plans. One row `('runs', name, 'built in' or NULL, 'stable' or NULL)` for each function they call
/// that is volatile, an aggregate over one included, or that is the server's own and stable, read
/// from the stored expression, since `pg_depend` records nothing for a built-in and every aggregate is labelled
/// immutable ([`read_only`]); one `('calls', name)` for each function of
/// a user's or an extension's not labelled volatile that one calls, whose body may still be
/// ([`reached_functions`]); and one `('locks')` where one locks the rows it reads (`FOR UPDATE`,
/// `FOR SHARE`, at any level of it), as the statement's own locking clause would. A materialized view is a stored relation: what its definition calls
/// runs at a refresh, and a read of it reaches none of the relations it was made from. A policy's relations are among what a read reaches, and never among what a write does: it only reads them.
///
/// This one is asked of a relation the statement reads.
pub const READ_ERRORS_QUERY: RelationQuery = RelationQuery::new(concat!(
    "WITH RECURSIVE ", named!(), ", ", read_relations!(), ", ", present!(present_of!("r")), ", ", trees!(read_trees!()), " ",
    rest!(), " UNION ALL ", open_relations!("r"), " UNION ALL ", depends_on!(read_dependers!("r"))
));

/// [`READ_ERRORS_QUERY`] of a relation the statement writes, `$1`, which the write reads too; `$2` is
/// whether a row it writes may change a key another table's foreign key refers to.
///
/// What the write reaches (`w`) and what it reads (`r`) are each a walk of the relations' edges, and
/// `rel` is both: a relation both reach is in both. No index of `pg_constraint` leads with
/// `confrelid`, so the keys that act on another table (`acted`) and those that refer to `w` are each
/// read in one scan of it, and only where `$2`.
pub const WRITE_ERRORS_QUERY: &str = concat!(
    "WITH RECURSIVE ", named!(), ", ", read_relations!(), ", \
    acted(parent, child) AS MATERIALIZED (SELECT k.confrelid, k.conrelid FROM pg_catalog.pg_constraint k WHERE $2::pg_catalog.bool AND k.contype OPERATOR(pg_catalog.=) 'f'::pg_catalog.\"char\" \
      AND (k.confdeltype OPERATOR(pg_catalog.=) ANY ('{c,n,d}'::pg_catalog.\"char\"[]) OR k.confupdtype OPERATOR(pg_catalog.=) ANY ('{c,n,d}'::pg_catalog.\"char\"[]))), \
    w(oid) AS (SELECT n.oid FROM named n UNION SELECT e.child FROM w CROSS JOIN LATERAL (", edges!("w.oid"), " \
      UNION ALL SELECT a.child FROM acted a WHERE a.parent OPERATOR(pg_catalog.=) w.oid) AS e(child)), \
    rel(oid) AS (SELECT w.oid FROM w UNION SELECT r.oid FROM r), ",
    domains!(concat!("SELECT t.oid FROM pg_catalog.pg_attribute a JOIN pg_catalog.pg_type t ON t.oid OPERATOR(pg_catalog.=) a.atttypid \
        WHERE a.attrelid ", among!("w"), " AND a.attnum OPERATOR(pg_catalog.>) 0 AND NOT a.attisdropped AND t.typtype OPERATOR(pg_catalog.=) 'd'::pg_catalog.\"char\" \
      UNION SELECT e.oid FROM pg_catalog.pg_attribute a JOIN pg_catalog.pg_type t ON t.oid OPERATOR(pg_catalog.=) a.atttypid \
        JOIN pg_catalog.pg_type e ON e.oid OPERATOR(pg_catalog.=) t.typelem \
        WHERE a.attrelid ", among!("w"), " AND a.attnum OPERATOR(pg_catalog.>) 0 AND NOT a.attisdropped AND e.typtype OPERATOR(pg_catalog.=) 'd'::pg_catalog.\"char\"")),
    ", cons(oid) AS (SELECT c.oid FROM pg_catalog.pg_constraint c WHERE c.conrelid ", among!("w"), " \
      UNION SELECT c.oid FROM pg_catalog.pg_constraint c WHERE c.contypid ", among!("dom"), "), ",
    present!(present_of!("rel")), ", ",
    trees!(concat!(read_trees!(), " UNION SELECT y.polwithcheck::pg_catalog.text FROM pg_catalog.pg_policy y WHERE y.polrelid ", among!("w"))), " ",
    rest!(), " UNION ALL ", open_relations!("rel"), " UNION ALL ",
    depends_on!(concat!(
        read_dependers!("rel"), " \
        UNION ALL SELECT ", catalog!("pg_class"), ", w.oid, false FROM w \
        UNION ALL SELECT ", catalog!("pg_class"), ", i.indexrelid, false FROM pg_catalog.pg_index i WHERE i.indrelid ", among!("w"), " \
        UNION ALL SELECT ", catalog!("pg_attrdef"), ", ad.oid, false FROM pg_catalog.pg_attrdef ad WHERE ad.adrelid ", among!("w"), " \
        UNION ALL SELECT ", catalog!("pg_type"), ", dom.oid, false FROM dom \
        UNION ALL SELECT ", catalog!("pg_constraint"), ", cons.oid, false FROM cons"
    )), " \
    UNION ALL SELECT 'open', 'trigger', g.tgname::pg_catalog.text, NULL FROM pg_catalog.pg_trigger g \
      WHERE g.tgrelid ", among!("w"), " AND (NOT g.tgisinternal OR (g.tgparentid OPERATOR(pg_catalog.<>) '0'::pg_catalog.oid AND g.tgconstraint OPERATOR(pg_catalog.=) '0'::pg_catalog.oid)) \
        AND g.tgenabled OPERATOR(pg_catalog.<>) 'D'::pg_catalog.\"char\" \
    UNION ALL SELECT 'open', 'rule', q.rulename::pg_catalog.text, NULL FROM pg_catalog.pg_rewrite q \
      WHERE q.ev_class ", among!("w"), " AND q.rulename OPERATOR(pg_catalog.<>) '_RETURN'::pg_catalog.name AND q.ev_enabled OPERATOR(pg_catalog.<>) 'D'::pg_catalog.\"char\" \
    UNION ALL ", domain_names!(), " \
    UNION ALL SELECT 'name', f.code, f.field, f.name FROM pg_catalog.pg_index i \
      JOIN pg_catalog.pg_class ic ON ic.oid OPERATOR(pg_catalog.=) i.indexrelid JOIN pg_catalog.pg_class c ON c.oid OPERATOR(pg_catalog.=) i.indrelid \
      CROSS JOIN LATERAL (VALUES ('constraint'::pg_catalog.text, ic.relname::pg_catalog.text), ('table', c.relname::pg_catalog.text)) AS n(field, name) \
      CROSS JOIN LATERAL (VALUES (CASE WHEN i.indisexclusion THEN '23P01'::pg_catalog.text ELSE '23505'::pg_catalog.text END, n.field, n.name)) AS f(code, field, name) \
      WHERE i.indrelid ", among!("w"), " AND (i.indisunique OR i.indisexclusion) \
    UNION ALL SELECT 'name', '23502', 'column', a.attname::pg_catalog.text FROM pg_catalog.pg_attribute a \
      WHERE a.attrelid ", among!("w"), " AND a.attnum OPERATOR(pg_catalog.>) 0 AND NOT a.attisdropped AND a.attnotnull \
    UNION ALL SELECT 'name', f.code, 'table', c.relname::pg_catalog.text FROM pg_catalog.pg_class c \
      CROSS JOIN LATERAL (VALUES ('23502'::pg_catalog.text), ('23514')) AS f(code) WHERE c.oid ", among!("w"), " \
    UNION ALL SELECT 'name', f.code, f.field, f.name FROM (SELECT k.oid FROM pg_catalog.pg_constraint k WHERE k.conrelid ", among!("w"), " AND k.contype OPERATOR(pg_catalog.=) 'f'::pg_catalog.\"char\" \
        UNION SELECT k.oid FROM pg_catalog.pg_constraint k WHERE $2::pg_catalog.bool AND k.contype OPERATOR(pg_catalog.=) 'f'::pg_catalog.\"char\" AND k.confrelid ", among!("w"), ") z \
      JOIN pg_catalog.pg_constraint k ON k.oid OPERATOR(pg_catalog.=) z.oid CROSS JOIN LATERAL (VALUES ('23503'::pg_catalog.text), ('23001')) AS e(code) \
      CROSS JOIN LATERAL (VALUES (e.code, 'constraint'::pg_catalog.text, k.conname::pg_catalog.text), (e.code, 'table', ", relname!("k.conrelid"), "), \
        (e.code, 'table', ", relname!("k.confrelid"), ")) AS f(code, field, name) \
      WHERE f.name IS NOT NULL AND (e.code OPERATOR(pg_catalog.=) '23503'::pg_catalog.text OR ($2::pg_catalog.bool AND k.confrelid ", among!("w"), " \
        AND (k.confdeltype OPERATOR(pg_catalog.=) 'r'::pg_catalog.\"char\" OR k.confupdtype OPERATOR(pg_catalog.=) 'r'::pg_catalog.\"char\"))) \
    UNION ALL SELECT 'name', '23P01', 'constraint', k.conname::pg_catalog.text FROM pg_catalog.pg_constraint k \
      WHERE k.conrelid ", among!("w"), " AND k.contype OPERATOR(pg_catalog.=) 'x'::pg_catalog.\"char\""
);

/// [`READ_ERRORS_QUERY`]'s rows for what the statement names beside its relations: `$1` and `$2` are
/// `text[]` of the functions and the types it names. Asked of every statement, since what holds of
/// each (the server's version, a cast between two built-in types) is among its rows.
pub const NAMED_ERRORS_QUERY: &str = concat!(
    "WITH RECURSIVE ",
    domains!("SELECT t.oid FROM pg_catalog.pg_type t WHERE t.typname OPERATOR(pg_catalog.=) ANY ($2::pg_catalog.text[]) AND t.typtype OPERATOR(pg_catalog.=) 'd'::pg_catalog.\"char\""),
    ", cons(oid) AS (SELECT c.oid FROM pg_catalog.pg_constraint c WHERE c.contypid ", among!("dom"), "), ",
    present!("SELECT t.oid FROM pg_catalog.pg_type t WHERE t.typname OPERATOR(pg_catalog.=) ANY ($2::pg_catalog.text[]) \
      UNION SELECT p.prorettype FROM pg_catalog.pg_proc p WHERE p.proname OPERATOR(pg_catalog.=) ANY ($1::pg_catalog.text[])"), ", ",
    trees!("SELECT p.proargdefaults::pg_catalog.text FROM pg_catalog.pg_proc p WHERE p.proname OPERATOR(pg_catalog.=) ANY ($1::pg_catalog.text[]) AND p.proargdefaults IS NOT NULL"), " ",
    rest!(), " UNION ALL ",
    depends_on!(concat!("SELECT ", catalog!("pg_type"), ", dom.oid, false FROM dom UNION ALL SELECT ", catalog!("pg_constraint"), ", cons.oid, false FROM cons")), " \
    UNION ALL SELECT 'open', 'function', p.proname::pg_catalog.text, 'reads' FROM pg_catalog.pg_proc p \
      WHERE p.oid OPERATOR(pg_catalog.>=) '16384'::pg_catalog.oid AND p.proname OPERATOR(pg_catalog.=) ANY ($1::pg_catalog.text[]) \
    UNION ALL SELECT 'open', 'type', t.typname::pg_catalog.text, 'reads' FROM pg_catalog.pg_type t ", coded_from!(), " \
      WHERE t.typname OPERATOR(pg_catalog.=) ANY ($2::pg_catalog.text[]) AND ", coded!(), " \
    UNION ALL ", domain_names!()
);

/// Every operator a user or an extension defined, by name: the only ones [`OPERATORS_QUERY`] can find.
pub const USER_OPERATORS_QUERY: &str = "SELECT DISTINCT o.oprname::pg_catalog.text FROM pg_catalog.pg_operator o WHERE o.oid OPERATOR(pg_catalog.>=) '16384'::pg_catalog.oid";

/// `$1` is a `text[]` of the operators the statement writes, `$2` an `oid[]` of the types of a user's
/// present, as [`READ_ERRORS_QUERY`] reports them, and `$3` how many: one `('open', 'operator', its name)`
/// per operator of a user's or an extension's it may call, on the rule [`READ_ERRORS_QUERY`] states. Apart
/// from it, since whether one may be called rests on the types present and nothing else of the
/// statement, which few statements differ in.
pub const OPERATORS_QUERY: &str = concat!(
    "WITH present(oid) AS (SELECT ($2::pg_catalog.oid[])[n] FROM pg_catalog.generate_series(1, $3::pg_catalog.int4) AS n) \
    SELECT 'open'::pg_catalog.text, 'operator'::pg_catalog.text, o.oprname::pg_catalog.text, \
        CASE WHEN (SELECT p.provolatile FROM pg_catalog.pg_proc p WHERE p.oid OPERATOR(pg_catalog.=) o.oprcode::pg_catalog.oid) OPERATOR(pg_catalog.<>) 'v'::pg_catalog.\"char\" THEN 'reads'::pg_catalog.text END FROM pg_catalog.pg_operator o \
      WHERE o.oid OPERATOR(pg_catalog.>=) '16384'::pg_catalog.oid AND o.oprname OPERATOR(pg_catalog.=) ANY ($1::pg_catalog.text[]) \
      AND ((o.oprleft OPERATOR(pg_catalog.<) '16384'::pg_catalog.oid OR o.oprleft OPERATOR(pg_catalog.=) ANY (SELECT present.oid FROM present)) \
          AND (o.oprright OPERATOR(pg_catalog.<) '16384'::pg_catalog.oid OR o.oprright OPERATOR(pg_catalog.=) ANY (SELECT present.oid FROM present)) \
        OR o.oprleft OPERATOR(pg_catalog.=) '0'::pg_catalog.oid \
        OR NOT EXISTS (SELECT 1 FROM pg_catalog.pg_operator b WHERE b.oid OPERATOR(pg_catalog.<) '16384'::pg_catalog.oid AND b.oprname OPERATOR(pg_catalog.=) o.oprname \
          AND b.oprleft OPERATOR(pg_catalog.=) b.oprright AND b.oprleft OPERATOR(pg_catalog.=) CASE \
          WHEN o.oprleft OPERATOR(pg_catalog.<) '16384'::pg_catalog.oid OR o.oprleft OPERATOR(pg_catalog.=) ANY (SELECT present.oid FROM present) THEN o.oprleft \
          WHEN o.oprright OPERATOR(pg_catalog.<) '16384'::pg_catalog.oid OR o.oprright OPERATOR(pg_catalog.=) ANY (SELECT present.oid FROM present) THEN o.oprright \
          ELSE 'pg_catalog.text'::pg_catalog.regtype::pg_catalog.oid END))"
);

/// What [`errors`] asks of a statement as the analysis rewrites it, or `None` where it calls a
/// function that runs SQL it is given. Each list is sorted, since the parse gives the tables in no
/// order and a need is named by what it asks.
#[cfg_attr(test, derive(Debug, PartialEq))]
pub(crate) struct Request {
    /// The relations it reads, each asked of alone ([`READ_ERRORS_QUERY`]).
    read: Vec<String>,
    /// The relations it writes, each asked of alone ([`WRITE_ERRORS_QUERY`]), and whether a row it
    /// writes may change a key.
    written: Vec<String>,
    keys: bool,
    /// The functions it calls and the types it names, asked of together ([`NAMED_ERRORS_QUERY`]).
    functions: Vec<String>,
    types: Vec<String>,
    /// The functions a field selection may call, each asked of alone: one the columns say is a
    /// column is asked of no more, and leaves the rest as they were asked.
    fields: Vec<String>,
    /// The operators the statement writes.
    operators: Vec<String>,
}

impl Request {
    /// The rows of the three queries, asked together.
    fn rows(&self, host: &Host) -> Lazy<Result<Vec<Vec<Value>>, DbError>> {
        let read = by_relation(host, READ_ERRORS_QUERY, &self.read);
        let written = host.query_each(WRITE_ERRORS_QUERY, self.written.iter().map(|t| vec![json!(t), json!(self.keys)]), Scope::Statement);
        let named = host.query_each(NAMED_ERRORS_QUERY, self.named().into_iter(), Scope::Statement);
        let (read, written, named) = (read?, written?, named?);
        Some(read.and_then(|read| Ok([read, written?, named?].concat())))
    }

    /// What [`NAMED_ERRORS_QUERY`] is asked of.
    fn named(&self) -> Vec<Vec<Value>> {
        let alone = self.fields.iter().map(|f| vec![json!([f]), json!([])]);
        std::iter::once(vec![json!(self.functions), json!(self.types)]).chain(alone).collect()
    }
}

/// `names`, sorted, each once.
fn sorted(names: &[String]) -> Vec<String> {
    let mut names = names.to_vec();
    names.sort_unstable();
    names.dedup();
    names
}

/// Every name the statement may call a function by, as far as a call may act: those it calls, and
/// each a field selection writes that one argument can call a volatile function of, or a user's or an
/// extension's ([`crate::cardinality::ATTRIBUTE_FUNCTIONS_QUERY`]), but where each `t.f` of the name
/// is a column of the relation `t` ([`analyze::Analysis::columns`]), as Postgres reads it first, from
/// the columns the inference asks of each relation. A field is a call where the server will not say.
pub(crate) fn calls(parsed: &analyze::Analysis, host: &Host) -> Lazy<Vec<String>> {
    let mut calls = parsed.functions.clone();
    calls.extend(field_calls(parsed, host)?);
    calls.sort_unstable();
    calls.dedup();
    Some(calls)
}

/// The names of [`calls`] a field selection calls.
pub(crate) fn field_calls(parsed: &analyze::Analysis, host: &Host) -> Lazy<Vec<String>> {
    let callable = callable_fields(parsed, host)?;
    let asked: Vec<&(String, String)> = parsed.columns.iter().filter(|(_, f)| callable.contains(f)).collect();
    let mut relations: Vec<&str> = asked.iter().map(|(t, _)| t.as_str()).collect();
    relations.dedup();
    let columns = if relations.is_empty() { Ok(Vec::new()) } else { by_relation(host, COLUMNS_QUERY, &relations)? };
    let rows = columns.unwrap_or_default();
    let has = |t: &str, f: &str| rows.iter().any(|row| row.first().and_then(Value::as_str) == Some(t) && row.get(1).and_then(Value::as_array).is_some_and(|names| names.iter().any(|n| n.as_str() == Some(f))));
    let mut calls: Vec<String> = callable.iter().filter(|f| parsed.fields.contains(f)).cloned().collect();
    calls.extend(asked.iter().filter(|(t, f)| !has(t, f)).map(|(_, f)| f.clone()));
    calls.sort_unstable();
    calls.dedup();
    Some(calls)
}

/// The names a field selection writes, a column's of [`analyze::Analysis::columns`] among them, that
/// one argument can call a function of that may act; each one where the server will not say.
fn callable_fields(parsed: &analyze::Analysis, host: &Host) -> Lazy<Vec<String>> {
    let mut written: Vec<String> = parsed.fields.iter().cloned().chain(parsed.columns.iter().map(|(_, f)| f.clone())).collect();
    written.sort_unstable();
    written.dedup();
    if written.is_empty() {
        return Some(written);
    }
    Some(match host.rows(ATTRIBUTE_FUNCTIONS_QUERY, Vec::new(), Scope::Session)? {
        Ok(rows) => {
            let may_act = acting_attributes(&rows);
            written.into_iter().filter(|f| may_act.contains(f.as_str())).collect()
        }
        Err(_) => written,
    })
}

/// The field names with an overload that may act ([`ATTRIBUTE_FUNCTIONS_QUERY`]).
pub(crate) fn acting_attributes(rows: &[Vec<Value>]) -> std::collections::HashSet<String> {
    rows.iter().filter(|row| row.get(2).and_then(reylo_engine_core::host::as_bool) != Some(false)).filter_map(|row| row.first().and_then(Value::as_str).map(String::from)).collect()
}

/// Whether the server's function of this name runs SQL it is given as text.
pub(crate) fn runs_sql(name: &str) -> bool {
    RUNS_SQL.contains(&name)
}

/// `called` is what [`calls`] says the statement calls.
pub(crate) fn request(parsed: &analyze::Analysis, called: &[String]) -> Option<Request> {
    if called.iter().any(|f| runs_sql(f)) {
        return None;
    }
    let mut operators = parsed.operators.clone();
    operators.extend(IMPLICIT_OPERATORS.map(String::from));
    Some(Request {
        read: sorted(&parsed.named),
        written: sorted(&parsed.write_set),
        keys: !parsed.write_set.is_empty() && parsed.changes_keys,
        functions: sorted(&parsed.functions),
        types: sorted(&parsed.types),
        fields: sorted(&called.iter().filter(|f| !parsed.functions.contains(f)).cloned().collect::<Vec<_>>()),
        operators: sorted(&operators),
    })
}

/// Asks a statement's [`Request`] in its first round, beside its other needs, since it waits on
/// nothing but the parse: asked only once the analysis is done, it would take a round of its own.
pub fn prefetch(rewritten: &str, host: &Host) {
    let Ok(parsed) = analyze::analyze(rewritten) else { return };
    // Every field one argument can call a function of that may act, asked before the relations'
    // columns say which are columns, so the verdicts take no round of their own.
    let mut called = parsed.functions.clone();
    called.extend(callable_fields(&parsed, host).unwrap_or_default());
    if let Some(request) = request(&parsed, &called) {
        let _ = request.rows(host);
        let _ = host.rows(USER_OPERATORS_QUERY, Vec::new(), Scope::Session);
        let _ = functions(&called, host);
    }
}

/// [`crate::cardinality::FUNCTIONS_QUERY`]'s rows for the functions a statement calls.
fn functions(called: &[String], host: &Host) -> Lazy<Result<Vec<Vec<Value>>, reylo_engine_core::api::DbError>> {
    host.query_each(FUNCTIONS_QUERY, called.iter().map(|f| vec![json!([f])]), Scope::Statement)
}

/// The rows of a statement's [`Request`], with those of [`OPERATORS_QUERY`] among them: `Some(None)`
/// where a query was refused.
pub(crate) fn catalog_rows(request: Request, host: &Host) -> Lazy<Option<Vec<Vec<Value>>>> {
    let rows = request.rows(host);
    let defined = host.rows(USER_OPERATORS_QUERY, Vec::new(), Scope::Session);
    let (rows, defined) = (rows?, defined?);
    let (Ok(mut rows), Ok(defined)) = (rows, defined) else { return Some(None) };
    let operators: Vec<&String> = request.operators.iter().filter(|o| defined.iter().any(|row| row.first().and_then(Value::as_str) == Some(o.as_str()))).collect();
    if !operators.is_empty() {
        let mut present: Vec<u32> = rows.iter().filter(|row| row.first().and_then(Value::as_str) == Some("present")).filter_map(|row| row.get(1).and_then(Value::as_str)?.parse().ok()).collect();
        present.sort_unstable();
        present.dedup();
        let Ok(opened) = host.query(OPERATORS_QUERY, vec![json!(operators), json!(present), json!(present.len())], Scope::Statement)? else { return Some(None) };
        rows.extend(opened);
    }
    Some(Some(rows))
}

/// The names each error the statement may raise can carry: `Some(None)` where it may run code the
/// server does not define, or names nothing the parse can read.
pub fn errors(analysis: &Analysis, host: &Host) -> Lazy<Option<Errors>> {
    if analysis.kind.is_none() {
        return Some(None);
    }
    let Ok(parsed) = analyze::analyze(&analysis.rewritten.sql) else { return Some(None) };
    let Some(request) = request(&parsed, &calls(&parsed, host)?) else { return Some(None) };
    Some(catalog_rows(request, host)?.and_then(|rows| narrowed(&rows)))
}

/// The volatile built-ins that write nothing, only answering anew for each call.
const VOLATILE_READS: &[&str] = &["random", "random_normal", "gen_random_uuid", "uuidv4", "uuidv7", "clock_timestamp", "timeofday"];

/// The stable built-ins that write: each gives the transaction an ID where it has none, which the
/// server's counter spends, the transaction's commit records and a standby refuses.
const STABLE_WRITES: &[&str] = &["txid_current", "pg_current_xact_id"];

/// Whether the engine finds nothing in the statement that could write: a SELECT with no data-modifying WITH query,
/// no locking clause and no `INTO`, which calls nothing volatile, what a built-in that writes must
/// be (`nextval`, `set_config`, `pg_advisory_lock`) but for [`STABLE_WRITES`], reaches no view, policy or
/// argument's default that does or that locks, and sets off nothing else of a user's or an
/// extension's that is: an operator or a cast. A function is taken at its label, as Postgres asks
/// of whoever writes one: one labelled `stable` or `immutable` that calls a volatile function goes
/// unseen. A type's input and output write nothing.
pub fn read_only(analysis: &Analysis, host: &Host) -> Lazy<bool> {
    if !analysis.diagnostics.is_empty() {
        return Some(false);
    }
    let quiet = |f: &str, stable: bool| if stable { !STABLE_WRITES.contains(&f) } else { VOLATILE_READS.contains(&f) };
    only_reads(&analysis.rewritten.sql, &quiet, host)
}

/// The functions of a user's or an extension's, not labelled volatile, that a view or a policy a
/// read of `sql` reaches calls, read from their stored expressions ([`READ_ERRORS_QUERY`]'s `calls`
/// rows): `Some(None)` where `sql` cannot be read so.
pub(crate) fn reached_functions(sql: &str, host: &Host) -> Lazy<Option<Vec<String>>> {
    let Ok(parsed) = analyze::analyze(sql) else { return Some(None) };
    let Some(request) = request(&parsed, &calls(&parsed, host)?) else { return Some(None) };
    let Some(rows) = catalog_rows(request, host)? else { return Some(None) };
    Some(Some(rows.iter().filter(|row| row.first().and_then(Value::as_str) == Some("calls")).filter_map(|row| row.get(1).and_then(Value::as_str).map(String::from)).collect()))
}

/// Whether a function's body calls nothing volatile, by the same reading, and so could say `stable`:
/// the built-ins that answer anew for each call count here, since a function that calls
/// `clock_timestamp()` is rightly volatile.
pub fn calls_nothing_volatile(body: &str, host: &Host) -> Lazy<bool> {
    only_reads(body, &|_, stable| stable, host)
}

/// `quiet` says whether the server's function of a name, labelled stable or immutable where the flag
/// is set and volatile where not, only reads.
fn only_reads(sql: &str, quiet: &dyn Fn(&str, bool) -> bool, host: &Host) -> Lazy<bool> {
    // A SELECT with no write anywhere: `SELECT … INTO`, which creates a table, is a command the
    // analysis does not read.
    let Ok(parsed) = analyze::analyze(sql) else { return Some(false) };
    if parsed.kind != analyze::StatementKind::Query || parsed.has_locking {
        return Some(false);
    }
    let called = calls(&parsed, host)?;
    let Some(request) = request(&parsed, &called) else { return Some(false) };
    let (rows, functions) = (catalog_rows(request, host), functions(&called, host));
    let (rows, functions) = (rows?, functions?);
    let (Some(rows), Ok(functions)) = (rows, functions) else { return Some(false) };
    let text = |row: &[Value], k: usize| row.get(k).and_then(Value::as_str).map(str::to_string);
    // A user's function of a built-in's name may be the one called.
    let a_users = |f: &str| rows.iter().any(|row| text(row, 0).as_deref() == Some("open") && text(row, 1).as_deref() == Some("function") && text(row, 2).as_deref() == Some(f));
    let reached = rows.iter().all(|row| match text(row, 0).as_deref() {
        Some("open") => text(row, 3).as_deref() == Some("reads"),
        Some("runs") => text(row, 2).is_some() && text(row, 1).is_some_and(|f| !runs_sql(&f) && quiet(&f, text(row, 3).is_some())),
        Some("locks") => false,
        _ => true,
    });
    // Each function it calls is in the catalog, and reads alone.
    let called = called.iter().all(|f| {
        functions.iter().find(|row| text(row, 0).as_deref() == Some(f.as_str())).is_some_and(|row| {
            let volatile = row.get(2).and_then(reylo_engine_core::host::as_bool) != Some(false);
            quiet(f, !volatile) && !(volatile && a_users(f))
        })
    });
    Some(reached && called)
}

/// What a [`Request`]'s rows say: nothing where one opens the statement.
fn narrowed(rows: &[Vec<Value>]) -> Option<Errors> {
    let text = |row: &[Value], k: usize| row.get(k).and_then(Value::as_str).map(str::to_string);
    let mut errors = Errors::default();
    for row in rows {
        match text(row, 0).as_deref() {
            Some("name") => {
                if let (Some(code), Some(field), Some(name)) = (text(row, 1), text(row, 2), text(row, 3)) {
                    errors.add(&code, &field, &name);
                }
            }
            // A type of a user's the statement's objects hold, which [`OPERATORS_QUERY`] reads.
            Some("present") => {}
            // SQL given as text may call anything, as it does where the statement runs it itself.
            Some("runs") if text(row, 1).is_some_and(|f| runs_sql(&f)) => return None,
            // What [`read_only`] and [`reached_functions`] read: a built-in's errors are the
            // server's own, a user's function a view or a policy calls opens a row of its own, and
            // a lock names nothing.
            Some("runs") | Some("calls") | Some("locks") => {}
            _ => return None,
        }
    }
    Some(errors)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_query_is_asked_alike_every_round() {
        let sql = "with p as (select o.id from orders o join users u on u.id = o.user_id join items i on i.order_id = o.id) \
            select p.id, lower(u.name), abs(r.n) from p left join users u on true left join reviews r on r.id = p.id \
            where r.n > 1 and u.name like 'a%'";
        let asked = || {
            let parsed = analyze::analyze(sql).unwrap();
            request(&parsed, &parsed.functions).unwrap()
        };
        let first = asked();
        for _ in 0..32 {
            let again = asked();
            assert_eq!(again, first);
        }
        assert_eq!(first.read, ["items", "orders", "reviews", "users"]);
        assert_eq!(first.operators, vec!["<", "<=", "<>", "=", ">", ">=", "~~"]);
    }

    #[test]
    fn a_field_that_is_a_column_leaves_nothing_to_ask_again() {
        let parsed = analyze::analyze("select o.id, o.total, o.label, lower('x'), 1::mood from orders o").unwrap();
        let asked = |fields: &[&str]| request(&parsed, &parsed.functions.iter().map(String::as_str).chain(fields.iter().copied()).map(String::from).collect::<Vec<_>>()).unwrap().named();
        let first = asked(&["label", "total"]);
        assert_eq!(first, [[json!(["lower"]), json!(["mood"])], [json!(["label"]), json!([])], [json!(["total"]), json!([])]]);
        assert!(asked(&["total"]).iter().chain(&asked(&[])).all(|ask| first.contains(ask)));
    }

    #[test]
    fn an_open_row_narrows_nothing() {
        let name = |code: &str, field: &str, n: &str| vec![json!("name"), json!(code), json!(field), json!(n)];
        let rows = vec![name("23505", "constraint", "users_pkey"), name("23505", "table", "users")];
        assert_eq!(serde_json::to_value(narrowed(&rows)).unwrap(), json!({ "23505": { "constraint": ["users_pkey"], "table": ["users"] } }));
        let mut open = rows.clone();
        open.push(vec![json!("open"), json!("trigger"), json!("audit"), Value::Null]);
        assert_eq!(narrowed(&open), None);
        assert_eq!(narrowed(&[]), Some(Errors::default()));
    }
}
