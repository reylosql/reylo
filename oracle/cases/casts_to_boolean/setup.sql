-- A value taken as a boolean, by a WHERE, a NOT, an AND or an OR, goes through a user's cast to one,
-- implicit or an assignment's, which may answer NULL for a value and true or false for a NULL: such a
-- test holds no column, and such an operator is NULL over what is not. A boolean beside them is as ever.
create type light as enum ('red', 'green');
create type door as enum ('open', 'shut');
create function lit(light) returns boolean language sql immutable as $$ select case when $1::text = 'green' then null else false end $$;
create function opened(door) returns boolean language sql immutable as $$ select case when $1::text = 'shut' then null else true end $$;
create cast (light as boolean) with function lit(light) as implicit;
create cast (door as boolean) with function opened(door) as assignment;
create table rooms (id int primary key, light light, door door, alarm light not null, booked boolean, note text);
insert into rooms values (1, null, null, 'green', true, 'n'), (2, 'red', 'open', 'red', null, null), (3, 'green', 'shut', 'green', false, 'm'), (4, null, 'open', 'red', false, null);
