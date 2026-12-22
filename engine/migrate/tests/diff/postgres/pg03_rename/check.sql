-- A not null Postgres named after the column keeps that name through the column's rename, which no
-- plan writes: Postgres 17 and older keep no not null by name, so a rename of one fails there.
do $$ begin
  if current_setting('server_version_num')::int >= 180000 and not exists (select from pg_constraint where conrelid = 'users'::regclass and contype = 'n' and conname = 'users_full_name_not_null') then
    raise exception 'the plan renamed the not null Postgres named';
  end if;
end $$;
