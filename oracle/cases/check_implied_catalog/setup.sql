-- Ways a row may come to break a CHECK the catalog calls validated. Each is tried in a block that
-- swallows the server's refusal, so the case shows what the server allows: where it refuses, the
-- statement over the table reads only rows that hold the CHECK.

-- 1. The column's collation changed to a case-insensitive one after the row was checked.
create table ct (id int primary key, kind text collate "C" not null, name text, constraint ct_name check (kind <> 'service' or name is not null));
insert into ct values (1, 'SERVICE', null);
do $$ begin
  execute 'create collation ci (provider = icu, locale = ''und-u-ks-level2'', deterministic = false)';
  begin
    execute 'alter table ct alter column kind type text collate ci';
  exception when others then raise notice 'collation change refused: %', sqlerrm;
  end;
exception when others then raise notice 'no ICU: %', sqlerrm;
end $$;

-- 2. A NOT ENFORCED CHECK (PostgreSQL 18; before it, none) made ENFORCED after a row that breaks it,
-- which 18 refuses of any CHECK and 19 of one a row breaks.
create table ne (id int primary key, kind text not null, body text);
do $$ begin
  if current_setting('server_version_num')::int >= 180000 then
    execute 'alter table ne add constraint ne_body check (kind <> ''x'' or body is not null) not enforced';
  end if;
end $$;
insert into ne values (1, 'x', null);
do $$ begin
  execute 'alter table ne alter constraint ne_body enforced';
exception when others then raise notice 'enforced refused: %', sqlerrm;
end $$;

-- 3. A NO INHERIT CHECK altered to INHERIT after a child that breaks it exists.
create table pa (id int primary key, kind text not null, body text, constraint pa_body check (kind <> 'x' or body is not null) no inherit);
create table pa_child () inherits (pa);
insert into pa_child values (1, 'x', null);
do $$ begin
  execute 'alter table pa alter constraint pa_body inherit';
exception when others then raise notice 'inherit refused: %', sqlerrm;
end $$;

-- 4. A child whose copy of the CHECK is NOT VALID made to inherit the parent.
create table ip (id int primary key, kind text not null, body text, constraint ip_body check (kind <> 'x' or body is not null));
create table ic (id int primary key, kind text not null, body text);
insert into ic values (1, 'x', null);
alter table ic add constraint ip_body check (kind <> 'x' or body is not null) not valid;
do $$ begin
  execute 'alter table ic inherit ip';
exception when others then raise notice 'inherit refused: %', sqlerrm;
end $$;

-- 5. A partition whose copy is NOT VALID, and one with no copy, attached.
create table pp (id int not null, kind text not null, body text, constraint pp_body check (kind <> 'x' or body is not null)) partition by list (id);
create table pp1 (id int not null, kind text not null, body text);
insert into pp1 values (1, 'x', null);
alter table pp1 add constraint pp_body check (kind <> 'x' or body is not null) not valid;
create table pp2 (id int not null, kind text not null, body text);
insert into pp2 values (2, 'x', null);
do $$ begin
  execute 'alter table pp attach partition pp1 for values in (1)';
exception when others then raise notice 'attach of a NOT VALID copy refused: %', sqlerrm;
end $$;
do $$ begin
  execute 'alter table pp attach partition pp2 for values in (2)';
exception when others then raise notice 'attach of no copy refused: %', sqlerrm;
end $$;

-- 6. A parent's CHECK validated ONLY on the parent, a child's rows unchecked.
create table vp (id int primary key, kind text not null, body text);
create table vc () inherits (vp);
insert into vc values (1, 'x', null);
alter table vp add constraint vp_body check (kind <> 'x' or body is not null) not valid;
do $$ begin
  execute 'alter table only vp validate constraint vp_body';
exception when others then raise notice 'only validate refused: %', sqlerrm;
end $$;

-- 7. A CHECK added to the parent ONLY, inheritable, with a child that breaks it.
create table op (id int primary key, kind text not null, body text);
create table oc () inherits (op);
insert into oc values (1, 'x', null);
do $$ begin
  execute 'alter table only op add constraint op_body check (kind <> ''x'' or body is not null)';
exception when others then raise notice 'only add refused: %', sqlerrm;
end $$;

-- 8. A child detached keeps its copy; a parent's CHECK then NO INHERIT with no children left.
create table dp (id int primary key, kind text not null, body text, constraint dp_body check (kind <> 'x' or body is not null));
create table dc () inherits (dp);
alter table dc no inherit dp;
do $$ begin
  execute 'alter table dc drop constraint dp_body';
exception when others then raise notice 'drop on the detached child refused: %', sqlerrm;
end $$;
insert into dc values (1, 'x', null);
do $$ begin
  execute 'alter table dc inherit dp';
exception when others then raise notice 're-inherit refused: %', sqlerrm;
end $$;
