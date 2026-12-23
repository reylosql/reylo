-- Names a statement gives its FROM items against the tables they read, on the default
-- (case-insensitive) collation: `ta` has the CHECK and `tb` has none, with the same columns.
create table ta (id int not null primary key, kind varchar(10) not null, name nvarchar(10) null, check (kind <> 'service' or name is not null));
create table tb (id int not null primary key, kind varchar(10) not null, name nvarchar(10) null);
insert into ta values (1, 'service', N'n'), (2, 'user', null);
insert into tb values (1, 'service', null), (2, 'service', null);
