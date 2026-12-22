-- A not null declared under a name no table's name and column's make (one name before its suffix)
-- is the schema's, made under that name, which a statement can name after; c's is Postgres's.
do $$ begin
  if current_setting('server_version_num')::int >= 180000 then
    if not exists (select from pg_constraint co join pg_attribute a on a.attrelid = co.conrelid and a.attnum = co.conkey[1] where co.conrelid = 't'::regclass and co.contype = 'n' and co.conname = 'a_not_null' and a.attname = 'a') then
      raise exception 'the not null on t.a is not named a_not_null';
    end if;
    if not exists (select from pg_constraint co join pg_attribute a on a.attrelid = co.conrelid and a.attnum = co.conkey[1] where co.conrelid = 't'::regclass and co.contype = 'n' and co.conname = 't_c_not_null' and a.attname = 'c') then
      raise exception 'the not null on t.c is not under the name Postgres made it';
    end if;
    execute 'comment on constraint a_not_null on t is ''named''';
    execute 'comment on constraint a_not_null on t is null';
  end if;
end $$;
