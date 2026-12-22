-- A declared not null renamed to another declared name, quoted and numbered, takes it, which a
-- statement can name after; c's is Postgres's.
do $$ begin
  if current_setting('server_version_num')::int >= 180000 then
    if not exists (select from pg_constraint co join pg_attribute a on a.attrelid = co.conrelid and a.attnum = co.conkey[1] where co.conrelid = 't'::regclass and co.contype = 'n' and co.conname = 'B_not_null1' and a.attname = 'b') then
      raise exception 'the not null on t.b is not named B_not_null1';
    end if;
    if not exists (select from pg_constraint co join pg_attribute a on a.attrelid = co.conrelid and a.attnum = co.conkey[1] where co.conrelid = 't'::regclass and co.contype = 'n' and co.conname = 't_c_not_null' and a.attname = 'c') then
      raise exception 'the not null on t.c is not under the name Postgres made it';
    end if;
    execute 'comment on constraint "B_not_null1" on t is ''named''';
    execute 'comment on constraint "B_not_null1" on t is null';
  end if;
end $$;
