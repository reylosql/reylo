-- A table an outer join may null takes only a claim a test of its own row proves: through nested
-- joins, a chain a RIGHT JOIN ends, NATURAL and comma joins.
create table orgs (id int primary key, name varchar(10));
create table members (id int primary key, kind varchar(10) not null, nick varchar(10), note varchar(10), check (nick is not null), check (kind <> 'x' or note is not null));
insert into orgs values (1, 'a'), (2, 'b'), (3, 'c');
insert into members values (1, 'x', 'n', 'nn');
