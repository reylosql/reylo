-- A scalar subquery inside an EXISTS's subquery still runs as ClickHouse describes the statement,
-- and its answer decides how the server folds what holds the EXISTS: `c2` comes back as a DateTime
-- where `t1` has a row and as a Nullable(DateTime64(3)) where it has none. Drawn by the generator
-- (--generate clickhouse --seed 1796443227 --case 266) and shrunk.
CREATE TABLE t0 (c0 Nullable(DateTime64(3)), c1 Nullable(Float64), c2 Array(Int32), c3 Nullable(DateTime64(3)) ALIAS c0) ENGINE = MergeTree ORDER BY tuple();
CREATE TABLE t1 (c0 Int32, c1 Array(String), c2 LowCardinality(String)) ENGINE = MergeTree ORDER BY c0;
INSERT INTO t1 (c0, c1, c2) VALUES (2147483647, [], '{"a":1}'), (7, ['a'], '{"a":1}'), (7, [], 'b,c'), (100, ['a'], 'abc')
