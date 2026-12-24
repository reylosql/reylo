-- A subquery's, a view's or a WITH query's column read from many places. It is typed as each place
-- leaves it: inside an aggregate or outside one, under a query that aggregates with no GROUP BY, and
-- under each assumption a recursive WITH query is typed by.
create table invoices (id integer primary key, qty integer not null, acct integer not null, grp integer, memo text) strict;
create table accounts (id integer primary key, name text not null) strict;
insert into invoices (id, qty, acct, grp, memo) values (1, 3, 2, null, 'quick'), (2, 1, 2, 8, null), (3, 0, 1, 0, '');
insert into accounts (id, name) values (1, 'a'), (2, 'b');
create view v0 as select id, qty as a, grp as b, acct as c from invoices;
create view v1 as select id, a + b + c as a, a + b as b, b + c as c from v0;
create view v2 as select id, a + b + c as a, a + b as b, b + c as c from v1;
create view v3 as select id, a + b + c as a, a + b as b, b + c as c from v2;
