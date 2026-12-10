-- A SELECT that may return a row its WHERE never passed (an aggregate with no GROUP BY, a HAVING with none, a GROUP BY with the empty grouping set) narrows nothing by its WHERE outside its own aggregates: what it reads there is a constant or a column of a query around it.
create table docs (id int primary key, a text, d text, j jsonb);
create table other (id int primary key, a text);
insert into docs values (1, 'k', 'k', '{"n": 1}'), (2, null, null, null), (3, 'x', 'x', '{}');
insert into other values (1, 'k');
create function concat_parts(text, text) returns text language sql immutable as 'select coalesce($1, '''') || coalesce($2, '''')';
create aggregate concat_all(text) (sfunc = concat_parts, stype = text);
