-- SQLite names a view's columns of one name apart, c0 and c0:1 up to c0:4, and past the fourth
-- with a number it draws each time a connection reads the schema: `drawn.sql` reads such a column,
-- whose name differs from run to run, and is refused; `numbered.sql` reads those up to c0:4 alone.
-- Drawn by the generator (--generate sqlite --seed 47525040357 --case 3848) and shrunk.
CREATE TABLE t0 (c0 TEXT NOT NULL, UNIQUE (c0)) STRICT;
CREATE VIEW v0 AS SELECT DISTINCT * FROM t0 AS a1 RIGHT JOIN t0 AS a2 ON a1.c0 = a2.c0 JOIN t0 AS a3 ON a1.c0 = a3.c0;
CREATE VIEW v1 AS SELECT * FROM v0 AS a4 JOIN t0 AS a5 USING (c0) JOIN v0 AS a6 ON a4.c0 = a6.c0;
