-- A LEFT JOIN's right side is one row beside the rows its ON matches and a row of NULLs beside the
-- rest. A value of it that is not NULL there is a second value: member 10 is team 2's, so
-- `coalesce(m.tenant, 1)` is 2 beside team 2 and 1 beside team 1, and finds both.
-- A plan that ends as the statement runs is beside some rows and not others, so a current plan or the
-- free one may be both, but for a LIMIT.
create table teams (id integer primary key, parent integer);
create table members (id integer primary key, tenant integer, email text not null, deleted_at integer);
create unique index members_email on members (email) where deleted_at is null;
insert into teams values (1, 2), (2, 1), (3, null);
insert into members values (10, 2, 'x', null), (11, 2, 'x', 1), (12, 3, 'y', null);
create table plans (id integer primary key, name text not null);
create table subs (id integer primary key, team integer not null unique, plan integer not null, ends_at integer not null);
insert into plans values (1, 'free'), (2, 'pro'), (3, 'old');
insert into subs values (1, 1, 2, 99999999999), (2, 2, 3, 5);
