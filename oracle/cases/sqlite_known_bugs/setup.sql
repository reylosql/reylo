-- A STRICT table's VIRTUAL generated REAL column comes back as an INTEGER where SQLite's sorter
-- or an ephemeral table holds it, through SQLite 3.54.1 (fixed upstream in bfff7ff37a), and on libSQL, which is built on
-- an older SQLite: a note while the release that runs the case is one of those (KNOWN_BUGS in
-- oracle/src/main.rs), shown by the same rows with the generated columns STORED.

-- sorted_generated.sql (--generate sqlite --seed 48095516679 --case 4307): the generated column's REAL reaches a sorter under ORDER BY.
-- endless_generated.sql (--generate sqlite --seed 52964286013 --case 741): the REAL reaches a materialized query's table, in a statement that never ends, so the rows that show the bug are held to the same rows with the columns STORED, one by one.
CREATE TABLE t0 (c0 REAL NOT NULL, c1 BLOB, c2 REAL GENERATED ALWAYS AS (c0) VIRTUAL, c3 REAL NOT NULL DEFAULT (0.0), PRIMARY KEY (c0)) STRICT;
CREATE TABLE t1 (c0 TEXT, c1 BLOB, PRIMARY KEY (c1)) STRICT;
