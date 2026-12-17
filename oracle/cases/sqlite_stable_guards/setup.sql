-- A strict test narrows a value only where every read of it in the row is the same value: SQLite
-- may compute a view's, a subquery's or a WITH query's column again wherever the query reads it,
-- having flattened the query into it or pushed a WHERE term down, so a test of a column that calls
-- random() proves nothing of the column read elsewhere. An aggregate's FILTER narrows its own
-- arguments alone, as a WHERE narrows the select list. The volatile views give a row NULL about
-- half the time, each time they compute it.
create table aa (id integer primary key, g integer not null, v integer, s text) strict;
create table bb (id integer primary key, g integer not null, v integer, s text) strict;
create view bview as select id, g, v, s from bb;
create view bflip as select id, g, case when random() < 0 then id end as v, s from bb;
create view bmix as select id, g, v, case when random() < 0 then id end as r from bb;
insert into aa (id, g, v, s) values (1, 1, 0, ''), (2, 1, null, null), (3, 2, 2, '{"k":1}'), (4, 2, null, '{"k":null}'), (5, 3, 1, 'a');
insert into bb (id, g, v, s) values (1, 1, null, '{"k":null}'), (2, 1, 2, null), (6, 3, 0, '{"k":2}'), (7, 4, 1, 'c'), (8, 1, 3, '{}'), (9, 4, null, '{"k":"x"}'), (10, 2, 4, '[]'), (11, 3, 5, '{"k":[1]}');
