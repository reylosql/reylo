-- A generated column's expression changed after the rows were checked: PostgreSQL 17's ALTER COLUMN
-- … SET EXPRESSION computes a stored column again, and PostgreSQL 18's virtual column reads the new
-- expression at once. Each is tried in a block that swallows the server's refusal.
create table se (id int primary key, n int not null, kind text generated always as (case when n = 1 then 'service' else 'other' end) stored, name text, constraint se_name check (kind <> 'service' or name is not null));
insert into se (id, n, name) values (1, 2, null);
do $$ begin
  execute 'alter table se alter column kind set expression as (''service'')';
exception when others then raise notice 'stored set expression refused: %', sqlerrm;
end $$;
do $$ begin
  execute 'create table sv (id int primary key, n int not null, kind text generated always as (case when n = 1 then ''service'' else ''other'' end) virtual, name text, constraint sv_name check (kind <> ''service'' or name is not null))';
  execute 'insert into sv (id, n, name) values (1, 2, null)';
  begin
    execute 'alter table sv alter column kind set expression as (''service'')';
  exception when others then raise notice 'virtual set expression refused: %', sqlerrm;
  end;
exception when others then
  raise notice 'virtual: %', sqlerrm;
  create table sv (id int primary key, n int not null, kind text, name text, constraint sv_name check (kind <> 'service' or name is not null));
end $$;
-- A column's type changed in place, binary-coercibly, from varchar(20) to text.
create table st (id int primary key, kind varchar(20) not null, name text, constraint st_name check (kind <> 'service' or name is not null));
insert into st values (1, 'other', null);
alter table st alter column kind type text;
