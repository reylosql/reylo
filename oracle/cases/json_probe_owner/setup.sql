-- Attacks on the probe narrowing of JSON a statement builds: a SELECT that may return a row its WHERE never passed narrows nothing by its WHERE or its inner joins' ON outside its own aggregates.
create table docs (id int primary key, a text, d text, j jsonb, n int);
create table other (id int primary key, a text, b text not null);
create table nothing (id int primary key, a text);
insert into docs values (1, 'k', 'k', '{"n": 1}', 1), (2, null, null, null, null), (3, 'x', 'x', '{}', 3);
insert into other values (1, 'k', 'k'), (2, null, 'z');
create function srf2(text) returns table(z text, w text) language sql as $$ select $1, $1 union all select null, 'n' $$;
