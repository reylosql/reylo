do $$ begin
  if not exists (select from pg_constraint where conrelid = 'users'::regclass and contype = 'n' and conname = 'first_name_not_null' and conkey = array[1]::smallint[]) then
    raise exception 'first_name lost its declared not null';
  end if;
end $$;
comment on constraint first_name_not_null on users is 'first';
comment on constraint last_name_not_null on users is 'last';
comment on constraint display_name_not_null on users is 'display';
comment on constraint "Short_Name_not_null1" on labels is 'short';
comment on constraint first_name_not_null on users is null;
comment on constraint last_name_not_null on users is null;
comment on constraint display_name_not_null on users is null;
comment on constraint "Short_Name_not_null1" on labels is null;
