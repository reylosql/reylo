-- A WHERE narrows only what reads its own FROM: a query that aggregates with no GROUP BY returns its one row over none, where an outer column or a constant was never tested.
create table docs (id int primary key, j jsonb, a text, b text, n numeric);
create table other (id int primary key, a text, b text);
insert into docs values (1, '{"name": "k"}', 'k', 'x', 1), (2, '{"name": null}', null, null, null), (3, '{}', 'K', 'y', 2);
insert into other values (1, 'k', 'x');
