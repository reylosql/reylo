-- A LEFT JOIN's right side is one row beside the rows its ON matches and a row of NULLs beside the
-- rest. A value of it that is not NULL there is a second value: member 10 is team 2's, so
-- `coalesce(m.tenant, 1)` is 2 beside team 2 and 1 beside team 1, and finds both.
create table teams (id integer primary key, parent integer);
create table members (id integer primary key, tenant integer, email text not null, deleted_at integer);
create unique index members_email on members (email) where deleted_at is null;
insert into teams values (1, 2), (2, 1), (3, null);
insert into members values (10, 2, 'x', null), (11, 2, 'x', 1), (12, 3, 'y', null);
