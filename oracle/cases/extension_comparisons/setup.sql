-- citext, pgvector and ltree define `=`, `<` and the rest over their own types, each NULL only for a NULL as the
-- built-ins are, and which values are equal is theirs to say: a CHECK or a WHERE over one lists no
-- value. A list or a range over a built-in type beside them is the built-in's. An operator of a
-- user's own of the name may answer NULL for anything.
create extension citext;
create extension ltree;
create type temp as (deg int);
create function temp_eq(temp, temp) returns boolean language sql immutable strict as $$ select null::boolean $$;
create operator = (leftarg = temp, rightarg = temp, function = temp_eq);
create table people (id int primary key, email citext not null, nick citext, path ltree not null, label ltree, heat temp not null, name text not null, note text, plan citext not null check (plan in ('free', 'paid')), rate numeric not null);
insert into people values (1, 'A@x.com', null, 'a.b', null, row(1), 'ann', null, 'FREE', 1.5), (2, 'b@x.com', 'Bo', 'a', 'a', row(2), 'bob', 'n', 'paid', 2);
-- An operator over a domain of an extension's type, which the server takes for a value of the domain before the extension's own.
create domain handle as citext;
create function handle_eq(handle, handle) returns boolean language sql immutable as $$ select null::boolean $$;
create operator <> (leftarg = handle, rightarg = handle, function = handle_eq);
create table handles (h handle not null, g handle not null);
insert into handles values ('a', 'b');
