-- ClickHouse folds a value it knows into what a statement computes as it runs: a CASE that a
-- constant or a parameter's value settles comes back as its branch's type. The analysis types
-- each column with no parameter's value known, and the type a run comes back with is one that
-- type keeps. Each statement was drawn by the generator and shrunk; its table names carry the
-- finding's number.

-- int_branch.sql (--generate clickhouse --seed 1796450582 --case 26): a parameter's value settles the CASE, which comes back as its branch's UInt8 where the statement computes an Int64.
CREATE TABLE t0_26 (c0 UInt64 DEFAULT 0, c1 LowCardinality(Nullable(String)), CONSTRAINT k0 CHECK c0 > -100) ENGINE = MergeTree ORDER BY c0;

-- decimal_branch.sql (--generate clickhouse --seed 1796450582 --case 440): a scalar subquery's answer settles the CASE, to no branch, a Nullable(Nothing), where the table holds a row, and to its Decimal branch where it holds none.
CREATE TABLE t0_440 (c0 Nullable(Int64), c1 Array(String)) ENGINE = Memory;
INSERT INTO t0_440 (c0, c1) VALUES (7, ['a']), (1, ['a']), (7, ['a']), (0, []);

-- decimal_constant_branch.sql (--generate clickhouse --seed 46840458970 --case 174): a constant settles the CASE past a parameter's branch, which drops the Nullable a CASE with no ELSE has.
CREATE TABLE t1_174 (c0 Nullable(Float64)) ENGINE = MergeTree ORDER BY tuple();
CREATE VIEW v1_174 AS SELECT 'a' AS c0 FROM t1_174 AS a3 WHERE (true < false OR 1.5 <> a3.c0);

-- bool_branch.sql (--generate clickhouse --seed 46840458970 --case 21): the CASE comes back as a Bool where it may give NULL.
CREATE TABLE t0_21 (c0 Decimal(18, 4)) ENGINE = Memory;

-- column_branch.sql (--generate clickhouse --seed 46840458970 --case 438): a CASE of constant conditions comes back as the column it settles on, a Decimal, where it may give NULL.
CREATE TABLE t0_438 (c0 Decimal(18, 4), c1 Nullable(String), c2 Array(String), c3 LowCardinality(String)) ENGINE = MergeTree ORDER BY tuple();

-- datetime_branch.sql (--generate clickhouse --seed 46840458970 --case 502): the statement's first values settle the CASE to a DateTime, and the column may be NULL.
CREATE TABLE t0_502 (c0 Nullable(Enum8('a' = 1, 'b' = 2, 'c' = 3))) ENGINE = MergeTree ORDER BY tuple();

-- array_branch.sql (--generate clickhouse --seed 46840458970 --case 603): with no parameter, a constant settles the CASE to its first branch's Array(UInt8), of the statement's Array(Nullable(Int32)).
CREATE TABLE t0_603 (c0 Nullable(Float64), c1 Nullable(Int32) DEFAULT 2147483647) ENGINE = Memory;
INSERT INTO t0_603 (c0, c1) VALUES (0.0, NULL);
CREATE TABLE t1_603 (c0 Nullable(Bool)) ENGINE = MergeTree ORDER BY tuple();

-- null_branch.sql (--generate clickhouse --seed 46840458970 --case 611): a CASE no branch of reaches comes back as a Nullable(Nothing).
CREATE TABLE t0_611 (c0 Nullable(Decimal(18, 4))) ENGINE = MergeTree ORDER BY tuple();

-- cast_decimal_branch.sql (--generate clickhouse --seed 46840458970 --case 756): a parameter's value settles the CASE on a Decimal branch, without the Nullable.
CREATE TABLE t0_756 (c0 Nullable(UUID), c1 Nullable(DateTime64(3))) ENGINE = MergeTree ORDER BY tuple();

-- null_decimal_branch.sql (--generate clickhouse --seed 46840458970 --case 780): a constant settles the CASE on no branch, a Nullable(Nothing).
CREATE TABLE t2_780 (c0 Date) ENGINE = MergeTree ORDER BY c0;

-- nested_bool_branch.sql (--generate clickhouse --seed 47272846803 --case 314): the statement's first values settle the CASE to a Bool, and another value reaches a branch that gives NULL.
CREATE TABLE t0_314 (c0 Nullable(Int32)) ENGINE = MergeTree ORDER BY tuple();
INSERT INTO t0_314 (c0) VALUES (2147483647), (-1), (NULL), (7);

-- aggregate_branch.sql (--generate clickhouse --seed 47656091250 --case 1326): an EXISTS settles the CASE that holds the aggregate, which folds it away where the view holds no row, so the statement returns no row where its tables are empty.
CREATE TABLE t0_1326 (c0 Nullable(Int32), c1 Decimal(18, 4), c2 Nullable(Float64), c3 Bool, c4 String DEFAULT '12') ENGINE = MergeTree ORDER BY c1;
INSERT INTO t0_1326 (c0, c1, c2, c3, c4) VALUES (-1, toDecimal64('1.5', 4), 0.0, true, 'b,c');
CREATE VIEW v0_1326 AS SELECT a1.c1 AS c0, 'a' AS c1 FROM t0_1326 AS a1;

-- exists_branch.sql, exists_branch_limited.sql, aggregate_condition.sql and parameter_branch.sql: an EXISTS that finds no row as the type check reads the table takes the CASE to its aggregate, and one that finds the rows a run's table holds takes it to the constant, a row for each of them; a LIMIT 1 still bounds it, a condition of an aggregate's own keeps the one row, and a parameter takes the choice either way.
CREATE TABLE t0_exists (c0 Float64) ENGINE = MergeTree ORDER BY tuple();

-- later_condition.sql (--generate clickhouse --seed 48368210480 --case 590): the first WHEN, which a parameter's value settles as the statement runs, decides the CASE before the second, which holds the aggregate.
CREATE TABLE t0_590 (c0 Nullable(Int32)) ENGINE = MergeTree ORDER BY tuple();

-- crossed_bounds.sql (--generate clickhouse --seed 48368210480 --case 1097): a BETWEEN whose lower bound, a parameter, passes what the UInt8 max(1) can be folds to 0, its aggregates with it.
CREATE TABLE t1_1097 (c0 Array(Int32)) ENGINE = Memory;

-- tuple_compared.sql: a tuple compared with a parameter's becomes, once the parameter is a value, an AND of its parts' comparisons, which folds to 0 with its aggregates where a part passes what the UInt8 column can be.
CREATE TABLE t2_tuple (c0 UInt8) ENGINE = Memory;

-- server_clock.sql: a condition on now(), which the server computes as it reads the statement, takes the choice to the aggregate in the morning and past it in the afternoon, so the type check can't count on the aggregate's one row.

-- failing_branch.sql (--generate clickhouse --seed 49683598565 --case 2358): with every table read as empty and the parameter a value, a branch that fails as it is computed folds away, and the CASE, with no branch left, comes back as a Nullable(Nothing), which no array holds.
CREATE TABLE t0_2358 (c0 Nullable(Enum8('a' = 1, 'b' = 2, 'c' = 3))) ENGINE = MergeTree ORDER BY tuple();
INSERT INTO t0_2358 (c0) VALUES ('a'), ('a'), (NULL);

-- values_apart.sql and table_alone.sql (review of reylosql/reylo#996): every table read as empty fails with the parameter a column, and its first two values settle the CASE apart, one to an array and one to no branch; with two tables, one alone read as empty settles it to NULL where both read so give an array.
CREATE TABLE t0_996 (id UInt8) ENGINE = Memory;
CREATE TABLE t1_996 (id UInt8) ENGINE = Memory;
INSERT INTO t0_996 VALUES (1);
INSERT INTO t1_996 VALUES (1);

-- later_value.sql (review of reylosql/reylo#996): the parameter's first two values fail as the statement runs, and the value it describes with settles the CASE, with every table read as empty, to no branch.
CREATE TABLE t2_996 (id UInt8) ENGINE = Memory;
INSERT INTO t2_996 VALUES (1);

-- later_date.sql (review of reylosql/reylo#996): the value the statement describes with fails with every table read as empty, and a later one settles the CASE there to no branch.

-- base_value.sql (review of reylosql/reylo#996): with every table read as empty, the values the search finds alone describe an array, and the value that works with the tables' rows gives no branch.

-- working_values.sql (review of reylosql/reylo#996): two values work with the tables' rows, and only the second settles the CASE, with every table read as empty, to no branch.

-- values_first.sql (review of reylosql/reylo#996): the server refuses the parameter as a column, so the types are read with a value, and with every table read as empty one value that works gives an array and another no branch.

-- one_value_fails.sql (review of reylosql/reylo#996): with every table read as empty one value that works with the rows gives an array and another fails, and that other gives no branch with t1_996 alone read as empty.

-- aggregate_compared.sql, aggregate_in_condition.sql, aggregate_beside_clock.sql and aggregate_around_clock.sql: a condition that compares an aggregate is no constant, and one on now() settles only its own choice, which stands beside the aggregate or inside it: each returns the aggregate's one row. unused_parameter.sql: a WITH item nothing reads, which the server leaves out with the parameter in it.
CREATE TABLE t1_3 (c0 Int32) ENGINE = MergeTree ORDER BY c0;

-- guarded_scalar.sql: a value read only where the table holds one row, else a zero. With three rows the server drops the guarded branch, whose scalar subquery returns several rows, as it reads the statement, and the parameter with it; both branches are an Int64.
CREATE TABLE t2_3 (c0 Int32) ENGINE = MergeTree ORDER BY c0;
INSERT INTO t2_3 (c0) VALUES (7), (8), (9);
