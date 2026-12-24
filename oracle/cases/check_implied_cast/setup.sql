-- An implicit cast to boolean by a function of a user's prints as the bare column in a CHECK
-- (`NOT t`), and the WHERE `t` calls the same function. A STABLE function's answer may change
-- after the row was written: the row's CHECK held when the function said false.
create type tri as enum ('a', 'b');
create table flags (v boolean not null);
insert into flags values (false);
create function tri_bool(tri) returns boolean language sql stable as $$ select coalesce(bool_or(v), false) from flags $$;
create cast (tri as boolean) with function tri_bool(tri) as implicit;
create table tb (id int primary key, t tri not null, note text, constraint tb_note check (not t or note is not null));
insert into tb values (1, 'a', null);
update flags set v = true;
