-- A parent's stored generated column whose partition or child computes it as a virtual one: the
-- catalog reads the parent's column as stored, while a row of the partition is computed again by
-- each reading session. Each way is tried in a block that swallows the server's refusal; where all
-- are refused, the tables are made plain and hold nothing of interest.
create table pv (id int not null, f float8 not null, kind text generated always as (f::text) stored, name text, constraint pv_name check (kind <> '0.30000000000000004' or name is not null)) partition by list (id);
do $$ begin
  execute 'create table pv1 partition of pv (kind generated always as (f::text) virtual) for values in (1)';
exception when others then
  raise notice 'partition of: %', sqlerrm;
  begin
    execute 'create table pv1 (id int not null, f float8 not null, kind text generated always as (f::text) virtual, name text, constraint pv_name check (kind <> ''0.30000000000000004'' or name is not null))';
    execute 'alter table pv attach partition pv1 for values in (1)';
  exception when others then
    raise notice 'attach: %', sqlerrm;
    execute 'drop table if exists pv1';
    execute 'create table pv1 partition of pv for values in (1)';
  end;
end $$;
select set_config('extra_float_digits', '0', false);
insert into pv (id, f, name) values (1, 0.30000000000000004, null);
select set_config('extra_float_digits', '1', false);
create table ip (id int primary key, f float8 not null, kind text generated always as (f::text) stored, name text, constraint ip_name check (kind <> '0.30000000000000004' or name is not null));
do $$ begin
  execute 'create table ic (kind text generated always as (f::text) virtual) inherits (ip)';
exception when others then
  raise notice 'inherits: %', sqlerrm;
  execute 'create table ic () inherits (ip)';
end $$;
select set_config('extra_float_digits', '0', false);
do $$ begin
  insert into ic (id, f, name) values (1, 0.30000000000000004, null);
exception when others then raise notice 'child insert: %', sqlerrm;
end $$;
select set_config('extra_float_digits', '1', false);
