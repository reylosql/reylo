-- Names a statement gives its FROM items against the tables they read, on the default
-- (case-insensitive) collation: `ta` has the CHECK and `tb` has none, with the same columns.
create table ta (id int not null primary key, kind varchar(10) not null, name nvarchar(10) null, check (kind <> 'service' or name is not null));
create table tb (id int not null primary key, kind varchar(10) not null, name nvarchar(10) null);
insert into ta values (1, 'service', N'n'), (2, 'user', null);
insert into tb values (1, 'service', null), (2, 'service', null);
-- Names that are the server's own words, a variable's or a table variable's where they are written
-- without brackets, and one that holds a bracket.
create table [@t] (id int not null primary key, kind varchar(10) null, note nvarchar(10) null, check (kind <> 'x' or note is not null));
insert into [@t] values (1, 'x', N'n');
create table marked (id int not null primary key, [@kind] varchar(10) null, note nvarchar(10) null, check ([@kind] <> 'x' or note is not null));
insert into marked values (1, 'y', null), (2, 'x', N'n');
create table odd (n int identity not null primary key, [identitycol] int null, note nvarchar(10) null, check ([identitycol] <> 1 or note is not null));
insert into odd ([identitycol], note) values (5, null), (1, N'n');
create table marks (n int identity not null primary key, [$identity] int null, note nvarchar(10) null, check ([$identity] is null or note is not null));
insert into marks ([$identity], note) values (null, null), (1, N'n');
create table brk (id int not null primary key, [a] int null, [a]]b] int null, [a]]--b] int null, note nvarchar(10) null, check ([a] is null or note is not null));
insert into brk values (1, null, 1, 1, null), (2, 1, 2, 2, N'n');
