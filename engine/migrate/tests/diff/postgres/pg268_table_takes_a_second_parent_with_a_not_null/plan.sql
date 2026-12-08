-- file 1 of 2
do $$
begin
  if exists (select 1 from h where c is null) then
    raise exception 'existing rows in h have null values in column "c"'
      using errcode = 'not_null_violation', schema = 'public', table = 'h', column = 'c';
  end if;
end $$;
alter table h add constraint c_not_null check (c is not null) not valid;
-- file 2 of 2
alter table h validate constraint c_not_null;
alter table h alter column c set not null;
alter table h drop constraint c_not_null;
alter table h inherit b;
