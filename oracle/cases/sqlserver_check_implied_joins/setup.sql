-- A table an outer join may null takes only a claim a test of its own row proves: through nested
-- joins, a chain a RIGHT JOIN ends, FULL joins and APPLY. Every row a SELECT returns passed its WHERE
-- and the ON of each inner join, and a left join's ON tests only the rows it matched. Org 3 has no
-- member, member 2 has no note, and member 2 follows member 1.
create table orgs (id int not null primary key, name nvarchar(10) null);
create table members (id int not null primary key, kind varchar(10) not null, nick nvarchar(10) null, note nvarchar(10) null, check (nick is not null), check (kind <> 'x' or note is not null));
insert into orgs values (1, N'a'), (2, N'b'), (3, N'c');
insert into members values (1, 'x', N'n', N'nn'), (2, 'y', N'm', null);
-- A column named as a function, which a bare `user` is.
create table audits (id int not null primary key, [user] varchar(20) not null, note nvarchar(10) null, check ([user] <> 'dbo' or note is not null));
insert into audits values (1, 'app', null), (2, 'dbo', N'n');
