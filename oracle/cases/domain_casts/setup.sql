-- A cast to a domain runs the cast to its base type, domains over domains resolved: it is NULL
-- where that cast is, as for a JSON null cast to a number on PostgreSQL 18 and an infinite
-- timestamp cast to a time, and it is a user's cast where the base type's is.
create domain amount as numeric(12, 2);
create domain amount_2 as amount;
create domain since as numeric;
create domain moment as time;
create domain moment_nn as time not null;
create table readings (id int primary key, at timestamp not null, doc jsonb not null, n numeric not null);
insert into readings values (1, '2026-01-01 10:00', '1.5', 1.5), (2, 'infinity', 'null', 2.5);
-- A user's cast function targeting the base type, which the domain's cast then runs.
create function int_label(int4) returns text language sql immutable as 'select null::text';
create cast (int4 as text) with function int_label(int4);
create domain label as text;
-- A domain over an array type is that array: its cast casts each element to the element type,
-- domains resolved, and a domain over the domain is the same array again.
create domain amounts as numeric[];
create domain amounts_2 as amounts;
create domain moments as time[];
create domain labels as text[];
-- A domain over an array of a domain casts each element to that domain's base type, and an array
-- of a domain over an array is an array whose element type is that array.
create domain amount_item as numeric;
create domain amount_items as amount_item[];
create domain amount_items_2 as amount_items;
-- A chain of 32 domains resolves to its base type; a 33rd is past the depth the catalog follows.
create domain deep_1 as numeric;
do $$ begin for i in 2..33 loop execute format('create domain deep_%s as deep_%s', i, i - 1); end loop; end $$;
