-- In a database whose collation is case-sensitive, `pets` and `Pets` are two tables; only the
-- first has the CHECK.
alter database current collate Latin1_General_CS_AS;
GO
create table pets (id int not null primary key, kind varchar(10) not null, name nvarchar(10) null, check (kind <> 'dog' or name is not null));
create table Pets (id int not null primary key, kind varchar(10) not null, name nvarchar(10) null);
insert into pets values (1, 'dog', N'rex');
insert into Pets values (1, 'dog', null);
