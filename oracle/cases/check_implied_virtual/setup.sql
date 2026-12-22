-- A virtual generated column is computed when it is read, by the reading session: the output of a
-- float, a bytea or an interval as text turns on extra_float_digits, bytea_output and
-- IntervalStyle, though the casts count as immutable. The CHECK read the writer's text.
do $$ begin
  create table gf (id int primary key, f float8 not null, kind text generated always as (f::text) virtual, name text, constraint gf_name check (kind <> '0.30000000000000004' or name is not null));
  perform set_config('extra_float_digits', '0', false);
  insert into gf (id, f, name) values (1, 0.30000000000000004, null);
  perform set_config('extra_float_digits', '1', false);
exception when others then raise notice 'float: %', sqlerrm;
end $$;
do $$ begin
  create table gb (id int primary key, b bytea not null, kind text generated always as (b::text) virtual, name text, constraint gb_name check (kind <> '\x01' or name is not null));
  perform set_config('bytea_output', 'escape', false);
  insert into gb (id, b, name) values (1, '\x01', null);
  perform set_config('bytea_output', 'hex', false);
exception when others then raise notice 'bytea: %', sqlerrm;
end $$;
do $$ begin
  create table gi (id int primary key, i interval not null, kind text generated always as (i::text) virtual, name text, constraint gi_name check (kind <> '1 day' or name is not null));
  perform set_config('IntervalStyle', 'postgres_verbose', false);
  insert into gi (id, i, name) values (1, '1 day', null);
  perform set_config('IntervalStyle', 'postgres', false);
exception when others then
  raise notice 'interval: %', sqlerrm;
  create table gi (id int primary key, i interval not null, kind text, name text, constraint gi_name check (kind <> '1 day' or name is not null));
end $$;
-- The same as a stored column keeps the writer's text, which is what the CHECK read.
create table gs (id int primary key, f float8 not null, kind text generated always as (f::text) stored, name text, constraint gs_name check (kind <> '0.30000000000000004' or name is not null));
select set_config('extra_float_digits', '0', false);
insert into gs (id, f, name) values (1, 0.30000000000000004, null);
select set_config('extra_float_digits', '1', false);
