-- A table an outer join may null takes only a claim a test of its own row proves: through nested
-- joins, a chain a RIGHT JOIN ends, FULL joins and APPLY.
create table orgs (id int not null primary key, name nvarchar(10) null);
create table members (id int not null primary key, kind varchar(10) not null, nick nvarchar(10) null, note nvarchar(10) null, check (nick is not null), check (kind <> 'x' or note is not null));
insert into orgs values (1, N'a'), (2, N'b'), (3, N'c');
insert into members values (1, 'x', N'n', N'nn');
