-- libSQL is built on an older SQLite than the one Reylo reads statements with, and answers some
-- statements otherwise. Where SQLite, on the same rows, gives the analysis's answer, the
-- difference is libSQL's own. `count_and_false` is one row on SQLite, an aggregate with no GROUP
-- BY, and no row on libSQL when the table is empty. `overflowed_generated` reads a STRICT INTEGER
-- generated column whose expression overflows: SQLite refuses the value, and libSQL returns it as
-- a REAL.
create table t0 (c0 int not null, c1 text);
create table t1 (c0 integer, c1 integer generated always as (c0 + 1) virtual not null) strict;
