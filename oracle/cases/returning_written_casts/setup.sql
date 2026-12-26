-- A value a write gives a column of another type reaches it through an assignment cast, which a
-- user may define, and which may give NULL: a column of a type such a cast targets holds what the
-- cast made of the value, and a string literal or a bare parameter, which the server reads as the
-- column's own type, takes no cast.
create table t (id int primary key, note text, n int8);
insert into t values (1, null, null);
create type boxed as (v int);
create function boxed_text(boxed) returns text language sql as 'select null::text';
create cast (boxed as text) with function boxed_text(boxed) as assignment;
create table u (id int primary key, note varchar, other text);
insert into u values (1, 'a', 'b');
-- An operator of an extension's beside a built-in one of its name, as `hstore` adds `||`.
create function boxed_joined(boxed, boxed) returns text language sql as 'select null::text';
create operator || (leftarg = boxed, rightarg = boxed, function = boxed_joined);

-- A cast to a type of the database's own, whose sources the catalog query does not list.
create type mood as enum ('sad', 'ok');
create function mood_of(int) returns mood language sql immutable as $$ select case $1 when 1 then 'sad'::mood end $$;
create cast (int as mood) with function mood_of(int) as assignment;
create table people (id int primary key, mood mood);
insert into people values (1, 'ok'), (7, 'ok');
