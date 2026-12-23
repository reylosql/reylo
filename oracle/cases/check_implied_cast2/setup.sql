-- An implicit cast to boolean by a function of a user's, IMMUTABLE this time: a CHECK reads the
-- text column through it (`NOT kind`), and an INSERT writing `true` to the column stores the text
-- 'true', which the function maps to false, so the CHECK lets note be NULL.
create function yes(text) returns boolean language sql immutable as $$ select $1 = 'yes' $$;
create cast (text as boolean) with function yes(text) as implicit;
create table tc (id int primary key, kind text not null, note text, constraint tc_note check (not kind or note is not null));
insert into tc values (1, 'true', null);
