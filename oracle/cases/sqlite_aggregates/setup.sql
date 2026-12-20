-- sum() over integers raises "integer overflow" once the largest integer stands beside any
-- positive value, so a state seeded with it checks no statement that sums the column: the plain
-- state, seeded without extreme magnitudes, lets the aggregates run. A group has a row under a
-- GROUP BY, under a HAVING that holds only where a count of the query's own is positive, and in a
-- query of no FROM and no WHERE; a count of a column also finds a row where it is not NULL. A STRICT
-- table's INTEGER column holds integers alone, whose sum has a value over a row; a loose column's
-- may be a REAL, and `1e999` beside `-1e999` sums to NULL.
create table lines (id integer primary key, order_id integer not null, qty integer not null, note text) strict;
create table orders (id integer primary key, customer integer not null, cents integer not null, weight real);
