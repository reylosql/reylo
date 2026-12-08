-- file 1 of 2
do $$
begin
  if exists (select 1 from t where a is not distinct from null) then
    raise exception 'existing rows in t have null values in column "a"'
      using errcode = 'not_null_violation', schema = 'public', table = 't', column = 'a';
  end if;
end $$;
alter table t add constraint a_required not null a not valid;
-- file 2 of 2
alter table t validate constraint a_required;
