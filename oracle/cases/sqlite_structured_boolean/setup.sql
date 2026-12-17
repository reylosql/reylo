-- A structured parameter's `boolean` member is typed as a column declared BOOLEAN, which the
-- expansion's cast to boolean gives NUMERIC affinity.
create table flags (id integer primary key, on_off boolean not null);
insert into flags values (1, 1), (2, 0);
