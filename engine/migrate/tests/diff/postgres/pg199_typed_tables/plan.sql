-- file 1 of 3
do $$
begin
  if exists (select 1 from u where a is not distinct from null) then
    raise exception 'existing rows in u have null values in column "a"'
      using errcode = 'not_null_violation', schema = 'public', table = 'u', column = 'a';
  end if;
end $$;
alter table t of ty;
alter type ty2 add attribute y text cascade;
create table n of ty2;
alter table u alter column a set default 1;
alter table u add constraint a_not_null check (a is distinct from null) not valid;
alter table w alter column y set default 'y'::text;
-- file 2 of 3
create unique index concurrently u_pkey on u (a);
-- file 3 of 3
alter table u validate constraint a_not_null;
alter table u alter column a set not null;
alter table u drop constraint a_not_null;
alter table u add constraint u_pkey primary key using index u_pkey;
