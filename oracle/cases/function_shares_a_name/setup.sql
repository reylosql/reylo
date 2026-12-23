-- A `language sql` function that goes by the name of what its body reads. The server prints an
-- argument of a body stored parsed as `function.argument`, which is a column too where a FROM item
-- in scope goes by the function's name: only such a name is read neither way, and the call keeps
-- what the function declares. Every function stands in a schema of its own, since a name with
-- several overloads is not read.
create table todos (id int primary key, title text not null, org int not null, note text);
create table orgs (id int primary key, name text not null, note text);
create table nums (id int primary key, n int);

-- No arguments, in the table's schema and in another, stored parsed and as a string.
create function todos() returns setof todos language sql stable begin atomic select * from todos order by id; end;
create schema api;
create function api.todos() returns setof public.todos language sql stable begin atomic select * from public.todos order by id; end;
create schema as_string;
create function as_string.todos() returns setof public.todos language sql stable as $$ select * from public.todos order by id $$;
create function as_string.orgs(note text) returns table (v text) language sql stable as $$ select orgs.note from public.orgs where orgs.note is not null $$;

-- An argument that shares no name with a column, or has none.
create schema named;
create function named.todos(p_org int) returns setof public.todos language sql stable begin atomic select * from public.todos where org = p_org; end;
create schema keyed;
create function keyed.orgs(p_id int) returns setof public.orgs language sql stable begin atomic select * from public.orgs where id = p_id; end;
-- How many rows a lookup returns: a cast of the argument keeps the key, and one of the key, a test
-- beside it or a column that is no key does not.
create schema keyed_cast;
create function keyed_cast.orgs(p_id text) returns setof public.orgs language sql stable begin atomic select * from public.orgs where id = p_id::int; end;
create schema keyed_wider;
create function keyed_wider.orgs(p_id bigint) returns setof public.orgs language sql stable begin atomic select * from public.orgs where id = p_id; end;
create table events (id bigint primary key, name text not null);
create schema keyed_rounded;
create function keyed_rounded.events(p_id float8) returns setof public.events language sql stable begin atomic select * from public.events where id = p_id; end;
create schema keyed_or_all;
create function keyed_or_all.orgs(p_id int) returns setof public.orgs language sql stable begin atomic select * from public.orgs where p_id is null or id = p_id; end;
create schema keyed_table;
create function keyed_table.orgs(p_id int) returns table (id int, name text) language sql stable begin atomic select id, name from public.orgs where id = p_id; end;
create schema by_name;
create function by_name.orgs(p_name text) returns table (id int, name text) language sql stable begin atomic select id, name from public.orgs where name = p_name; end;
-- A function that returns no set returns one row, of NULLs where its body finds none.
create schema single;
create function single.orgs(p_id int) returns public.orgs language sql stable begin atomic select * from public.orgs where id = p_id; end;
-- A lookup through a function of the same name keeps the key, and so does the one it calls.
create schema wrapped;
create function wrapped.orgs(p_id int) returns setof public.orgs language sql stable begin atomic select * from keyed.orgs(p_id); end;
create schema unnamed;
create function unnamed.todos(int) returns setof public.todos language sql stable begin atomic select * from public.todos where org = $1; end;
create schema counted;
create function counted.todos(p_org int) returns bigint language sql stable begin atomic select count(*) from public.todos where org = p_org; end;
create schema returned;
create function returned.todos(p_org int) returns bigint language sql stable return (select count(*) from public.todos where org = p_org);

-- The table under an alias, whose columns no longer go by the function's name.
create schema aliased;
create function aliased.todos(org int) returns setof public.todos language sql stable begin atomic select t.* from public.todos t where t.org = todos.org; end;
create schema aliased_value;
create function aliased_value.todos(note text) returns table (v text) language sql stable begin atomic select todos.note from public.todos t where t.note is not null; end;
-- An alias that is the function's name.
create function tasks(p_org int) returns setof todos language sql stable begin atomic select tasks.* from todos tasks where tasks.org = p_org; end;
create function jobs(note text) returns table (v text) language sql stable begin atomic select $1 from todos jobs where jobs.note is not null; end;

-- An argument that shares its name with a column the function's name reaches.
create schema clash_where;
create function clash_where.todos(org int) returns setof public.todos language sql stable begin atomic select * from public.todos where org = $1; end;
create schema clash_value;
create function clash_value.todos(note text) returns table (v text) language sql stable begin atomic select $1 from public.todos where note is not null; end;
create schema clash_join;
create function clash_join.todos(note text) returns table (v text) language sql stable begin atomic select $1 from public.orgs o join public.todos on todos.id = o.id and todos.note is not null; end;
create schema clash_subquery;
create function clash_subquery.todos(note text) returns table (v text) language sql stable begin atomic select s.v from public.orgs, (select $1 as v from public.todos where note is not null) s; end;
create schema clash_lateral;
create function clash_lateral.todos(note text) returns table (v text) language sql stable begin atomic select s.v from public.todos cross join lateral (select $1 as v from public.orgs) s where todos.note is not null; end;
create schema clash_beside;
create function clash_beside.todos(note text) returns table (v text) language sql stable begin atomic select $1 from public.orgs where exists (select from public.todos where note is not null); end;
create schema clash_with;
create function clash_with.todos(note text) returns table (v text) language sql stable begin atomic with todos as (select id, note from public.orgs) select $1 from todos where todos.note is not null; end;
create type pair as (a int, b text);
create table pairs (id int primary key, p pair not null check ((p).b is not null));
create schema clash_composite;
create function clash_composite.pairs(p pair) returns table (v text) language sql stable begin atomic select ($1).b from public.pairs; end;
create schema clash_system;
create function clash_system.todos(tableoid oid) returns table (v oid) language sql stable begin atomic select $1 from public.todos; end;
-- No column goes by the argument's name, and a function of the table's row does: `todos.shout`.
create function shout(t todos) returns text language sql immutable as $$ select 'x' $$;
create schema clash_field;
create function clash_field.todos(shout text) returns table (v text) language sql stable begin atomic select $1 from public.todos; end;

-- Result columns that share a name with the table's.
create schema outs;
create function outs.todos(p_org int, out id int, out title text, out note text) returns setof record language sql stable begin atomic select id, title, note from public.todos where org = p_org; end;
create schema tabled;
create function tabled.todos(p_org int) returns table (id int, title text, note text) language sql stable begin atomic select id, title, note from public.todos where org = p_org; end;
-- An argument and a result column of one name.
create schema both_ways;
create function both_ways.todos(p_org int, inout id int, out title text) returns setof record language sql stable begin atomic select t.id, t.title from public.todos t where t.org = p_org and t.id = todos.id; end;

-- Whole rows.
create schema docs;
create function docs.todos(p_org int) returns table (doc jsonb) language sql stable begin atomic select to_jsonb(todos) from public.todos where org = p_org; end;
create schema rows_of;
create function rows_of.todos() returns setof public.todos language sql stable begin atomic select todos.* from public.todos; end;
create function orgs(o orgs) returns text language sql stable begin atomic select o.name; end;

-- A function that calls another of its name.
create schema through;
create function through.todos() returns setof public.todos language sql stable begin atomic select * from api.todos(); end;
create schema itself;
create function itself.todos(p int) returns table (id int, note text) language sql stable as $$ select id, note from public.todos where p = 0 union all select id, note from itself.todos(p - 1) where p > 0 $$;

-- A server without the fix of Postgres bug 19848 gives the arguments of a body stored parsed the
-- names of all the function's, outputs among them: `a` is the second input here, and the first in a
-- string body.
create function shifted(out v int, a int, b int) language sql immutable begin atomic select a; end;
create function shifted_string(out v int, a int, b int) language sql immutable as $$ select a $$;

-- A call of one argument is a cast to a type of its name, but never to a row's.
create domain level as int;
create function level(x bigint) returns int language sql immutable as $$ select 7 $$;
create function nums(x bigint) returns int language sql immutable as $$ select 7 $$;
create view ranks as select 1 as rank;
create function ranks(x bigint) returns int language sql immutable as $$ select 7 $$;
create table round (id int primary key, amount numeric not null);
create domain floor as numeric;

-- The one column of a body may be the whole row of a table of one column.
create table tags (name text);
create schema one_column;
create function one_column.tags() returns setof public.tags language sql stable as $$ select tags from public.tags $$;
create schema one_column_atomic;
create function one_column_atomic.tags() returns setof public.tags language sql stable begin atomic select t from public.tags t; end;
create schema one_record;
create function one_record.tags() returns setof public.tags language sql stable as $$ select row(null::text) $$;
create table labels (name text not null);
create schema one_value;
create function one_value.labels() returns setof public.labels language sql stable as $$ select name from public.labels $$;

-- A whole row in a string body, where the caller has a column of its name, which is no such row.
create table teams (id int primary key, todos int not null);
create table crews (id int primary key, todos text not null);
create schema row_json;
create function row_json.todos(p int) returns jsonb language sql stable as $$ select coalesce(jsonb_agg(todos), '[]') from public.todos where org = p $$;
create schema row_text;
create function row_text.todos(p int) returns table (v text) language sql stable as $$ select todos::text from (select 1) x left join public.todos on todos.id = p and false $$;

create type counts as (todos int, done int);
create table squads (id int primary key, c counts not null);
create table nodes (id int primary key, parent int);
-- The row is an output's name too, and one read through a second function.
create schema row_output;
create function row_output.todos(p int) returns table (todos jsonb) language sql stable as $$ select coalesce(jsonb_agg(todos), '[]') from public.todos where org = p $$;
create schema row_twice;
create function row_twice.todos(p int) returns table (todos jsonb) language sql stable as $$ select todos from row_output.todos(p) $$;
create schema row_aliased;
create function row_aliased.todos(p int) returns table (t jsonb, title text) language sql stable as $$ select to_jsonb(t), t.title from public.todos t where t.org = p and t is not null $$;
create schema row_two;
create function row_two.todos(p int) returns table (todo jsonb, org jsonb) language sql stable as $$ select to_jsonb(t), to_jsonb(o) from public.todos t join public.orgs o on o.id = t.org where t.id = p $$;
-- A column of the body's that goes by its FROM item's name is no row.
create table status (id int primary key, status text not null);
create schema row_column;
create function row_column.status(p int) returns table (status text) language sql stable as $$ select status from public.status where id = p $$;
-- A row that is an entry of its own.
create schema row_entry;
create function row_entry.todos(p int) returns table (doc jsonb) language sql stable as $$ select to_jsonb(s.todos) from (select todos from public.todos where org = p) s $$;

-- A column of a query inside a body that goes by an argument's name through a cast or a COLLATE.
create table memos (id int primary key, memo text);
create schema cast_name;
create function cast_name.memos(memo text) returns table (v text) language sql stable as $$ select memo from (select memo::text from public.memos) s $$;
create schema collate_name;
create function collate_name.memos(memo text) returns table (v text) language sql stable as $$ select memo from (select memo collate "C" from public.memos) s $$;
create schema case_name;
create function case_name.memos(memo text) returns table (v text) language sql stable as $$ select memo from (select case when id is null then 'x' else memo end from public.memos) s $$;
create schema grouped_name;
create function grouped_name.memos(memo text) returns table (v text, n bigint) language sql volatile as $$ select case when random() < 0.5 then 'x' else memo end, count(*) from public.memos group by memo $$;
create table days (id int primary key, date date not null);
create schema cast_type;
create function cast_type.days(day timestamptz) returns table (d date, id int) language sql stable as $$ select distinct on (date) day::date, id from public.days order by date, id $$;
create schema distinct_name;
create function distinct_name.memos(memo text) returns table (v text) language sql stable as $$ select distinct on (memo) case when id > 0 then id::text else memo end from public.memos $$;

-- A call of one argument that is a row's column: no function `marks` takes a row of `pages`.
create table marks (id int primary key);
create table pages (id int primary key, marks text);
create function marks(x text) returns text language sql stable as $$ select coalesce(x, 'none') $$;
-- The same with an argument the call leaves out, and a table that goes by a built-in type's name.
create table sheets (id int primary key, notes text);
create function notes(x text, fallback text default 'none') returns text language sql stable as $$ select coalesce(x, fallback) $$;
create table point (id int primary key, marks text);
