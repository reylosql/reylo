-- A LEFT JOIN's right side is one row beside the rows its ON matches and a row of NULLs beside the
-- rest. A value of it that is not NULL there is a second value: member 10 is team 2's, so
-- `coalesce(m.tenant, 1)` is 2 beside team 2 and 1 beside team 1, and finds both.
create table teams (id int primary key, parent int);
create table members (id int primary key, tenant int, email text not null, deleted_at timestamptz);
create unique index members_email on members (email) where deleted_at is null;
create table notes (id int primary key, member int not null references members (id));
insert into teams values (1, 2), (2, 1), (3, null);
insert into members values (10, 2, 'x', null), (11, 2, 'x', now()), (12, 3, 'y', null);
insert into notes values (100, 10), (101, 12);
create table plans (id int primary key, name text not null);
create table subs (id int primary key, team int not null unique, plan int not null, ends_at timestamptz not null);
insert into plans values (1, 'free'), (2, 'pro'), (3, 'old');
insert into subs values (1, 1, 2, '2999-01-01'), (2, 2, 3, '2020-01-01');
create table links (team int primary key, member int not null);
insert into links values (2, 10), (3, 12);
create table settings (id int primary key default 1 check (id = 1), tenant int, tag int);
insert into settings values (1, 2, 7);
create table norms (id int primary key, tenant int, code int);
create unique index norms_code on norms ((coalesce(code, 0)));
insert into norms values (1, 2, null), (2, 3, 5);
