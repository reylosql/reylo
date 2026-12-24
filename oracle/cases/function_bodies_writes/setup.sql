-- A `language sql` function that writes, read as the statement in its body: a call in the outermost
-- FROM, or alone in a select list, returns what the write's RETURNING does.
create table items (id bigint generated always as identity primary key, sku text not null unique, qty int not null default 0, note text);
insert into items (sku, qty, note) values ('a', 1, 'n'), ('b', 0, null), ('c', 0, 'n');
create table archive (id bigint primary key, sku text not null, note text);
create function get_item(p_id bigint) returns table (id bigint, note text) language sql stable as $$ select id, note from items where id = p_id $$;

-- Each write, and each way to declare its rows.
create function add_item(p_sku text, p_qty int default 1) returns table (id bigint, sku text, note text) language sql as $$ insert into items (sku, qty) values (p_sku, p_qty) returning id, sku, note $$;
create function change_item(p_id bigint, p_qty int) returns table (id bigint, qty int, note text) language sql as $$ update items set qty = p_qty where id = p_id returning id, qty, note $$;
create function clear_items() returns table (id bigint, note text) language sql as $$ delete from items where qty = 0 returning id, note $$;
create function add_note(p_sku text, p_note text) returns table (id bigint, note text) language sql as $$ insert into items (sku, note) values (p_sku, p_note) returning id, note $$;
create function add_setof(p_sku text) returns setof items language sql as $$ insert into items (sku) values (p_sku) returning * $$;
create function add_atomic(p_sku text, p_qty int) returns table (id bigint, note text) language sql begin atomic insert into items (sku, qty) values (p_sku, p_qty) returning id, note; end;
create function add_unless_there(p_sku text) returns setof items language sql as $$ insert into items (sku) values (p_sku) on conflict (sku) do nothing returning * $$;
create function add_or_change(p_sku text, p_qty int) returns setof items language sql as $$ insert into items (sku, qty) values (p_sku, p_qty) on conflict (sku) do update set qty = excluded.qty returning * $$;
create function add_renamed(p_sku text, p_qty int) returns table (item bigint, amount bigint, label varchar) language sql as $$ insert into items (sku, qty) values (p_sku, p_qty) returning id, qty, sku $$;
set check_function_bodies = off;
create function merge_item(p_sku text, p_qty int) returns table (id bigint, sku text, note text) language sql as $$ merge into items i using (select p_sku as sku) s on s.sku = i.sku when matched then update set qty = p_qty when not matched then insert (sku, qty) values (s.sku, p_qty) returning i.id, i.sku, i.note $$;
reset check_function_bodies;

-- One row whatever the body returns: NULLs where it returns none.
create function add_row(p_sku text) returns items language sql as $$ insert into items (sku) values (p_sku) returning * $$;
create function change_row(p_id bigint) returns items language sql as $$ update items set qty = 2 where id = p_id returning * $$;
create function add_id(p_sku text, p_qty int) returns bigint language sql as $$ insert into items (sku, qty) values (p_sku, p_qty) returning id $$;
create function change_id(p_id bigint) returns bigint language sql as $$ update items set qty = 2 where id = p_id returning id $$;

-- A write in a WITH query of the body's.
create function add_with(p_sku text) returns table (id bigint, label text) language sql as $$ with i as (insert into items (sku) values (p_sku) returning id, sku) select id, sku from i $$;
create function add_from_with(p_sku text) returns setof items language sql as $$ with input as (select p_sku as sku) insert into items (sku) select sku from input returning * $$;
create function archive_item(p_id bigint) returns setof archive language sql as $$ with gone as (delete from items where id = p_id returning id, sku, note) insert into archive select id, sku, note from gone returning * $$;
create table i (x int);
insert into i values (1), (null);
-- The later write runs once the first has found its conflict, so the row is this statement's own by then, and nothing is returned.
create function change_twice(p_sku text) returns table (id bigint) language sql as $$ with earlier as (insert into items (sku) values (p_sku) on conflict (sku) do update set qty = 5 returning id) insert into items (sku) values (p_sku) on conflict (sku) do update set qty = (select 6 from earlier e where e.id = items.id) returning id $$;
-- `before` reads the table `i`, which stands before the WITH query of its name: under a caller's RECURSIVE it would read that query.
create table i_log (x int);
create function before_i() returns table (x int) language sql as $$ with before as (select x from i), i as (insert into i_log values (1) returning x) select before.x from before, i $$;
create function read_i() returns table (x int) language sql as $$ with w as (insert into i_log values (1) returning x) select i.x from i $$;
create function change_through(p_sku text) returns table (id bigint) language sql as $$ with e as (update items set qty = 9 where sku = p_sku returning id), up as (with s as (select id from e) insert into items (sku) values (p_sku) on conflict (sku) do update set qty = (select count(*) from s) returning id) select id from up $$;
create function change_ahead(p_sku text) returns table (id bigint) language sql as $$ with e as (update items set qty = 9 where sku = p_sku returning id), up as (with recursive s as (select id from t), t as (select id from e) insert into items (sku) values (p_sku) on conflict (sku) do update set qty = (select count(*) from s) returning id) select id from up $$;

-- An argument that calls a function, written or a default.
create table stamped (id bigint generated always as identity primary key, at timestamptz not null, by text);
create function stamp_at(p_by text, p_at timestamptz default now()) returns table (id bigint, at timestamptz, by text) language sql as $$ insert into stamped (at, by) values (p_at, p_by) returning id, at, by $$;
create function maybe(p text) returns text language sql immutable as $$ select nullif(p, 'a') $$;
create function add_doc(p_sku text) returns jsonb language sql as $$ insert into items (sku) values (p_sku) returning jsonb_build_object('id', id) $$;

-- A NULL argument of a strict function runs nothing.
create function strict_add(p_sku text) returns setof items language sql strict as $$ insert into items (sku) values (p_sku) returning * $$;
create function strict_add_row(p_sku text) returns items language sql strict as $$ insert into items (sku) values (p_sku) returning * $$;
create function strict_add_id(p_sku text) returns bigint language sql strict as $$ insert into items (sku) values (p_sku) returning id $$;

-- What stands between a write and its rows: a trigger that skips the row, and a rule.
create function skip_row() returns trigger language plpgsql as $$ begin return null; end $$;
create table skipped (id bigint primary key, v text not null);
create trigger skip before insert on skipped for each row execute function skip_row();
create function add_skipped(p bigint) returns setof skipped language sql as $$ insert into skipped values (p, 'x') returning * $$;
create function add_skipped_row(p bigint) returns skipped language sql as $$ insert into skipped values (p, 'x') returning * $$;
create function add_skipped_v(p bigint) returns text language sql as $$ insert into skipped values (p, 'x') returning v $$;
create view shown as select id, sku from items;
create trigger skip instead of insert on shown for each row execute function skip_row();
create function add_shown(p text) returns setof shown language sql as $$ insert into shown (sku) values (p) returning * $$;
create table ruled (id bigint primary key, v text not null);
create table ruled_log (id bigint, v text);
create rule three as on insert to ruled do instead insert into ruled_log select new.id, case n when 1 then new.v end from generate_series(1, 3) n returning ruled_log.*;
create function add_ruled(p bigint) returns setof ruled language sql as $$ insert into ruled values (p, 'x') returning * $$;
create table followed (id bigint primary key, v text not null);
create rule also as on insert to followed do also insert into ruled_log values (new.id, new.v);
create function add_followed(p bigint) returns setof followed language sql as $$ insert into followed values (p, 'x') returning * $$;

-- A path of the function's own finds another table than the session's.
create schema app;
create table app.items (id bigint generated always as identity, sku text, note text);
create function add_by_path(p_sku text) returns table (id bigint, sku text) language sql set search_path = app as $$ insert into items (sku) values (nullif(p_sku, 'a')) returning id, sku $$;
create function add_past_path(p_sku text) returns table (id bigint, sku text) language sql set search_path = app as $$ insert into public.items (sku) values (p_sku) returning id, sku $$;
create function add_as_definer(p_sku text) returns setof items language sql security definer as $$ insert into items (sku) values (p_sku) returning * $$;

-- Left as they are declared.
create function add_either(p text) returns setof items language sql as $$ insert into items (sku) values (p) returning * $$;
create function add_either(p int) returns setof items language sql as $$ insert into items (sku) values (p::text) returning * $$;
create function add_two(p_sku text) returns table (id bigint) language sql as $$ insert into items (sku) values (p_sku); update items set qty = 3 where sku = p_sku returning id $$;
create function add_through(p_sku text) returns table (id bigint) language sql as $$ select id from add_item(p_sku) $$;
