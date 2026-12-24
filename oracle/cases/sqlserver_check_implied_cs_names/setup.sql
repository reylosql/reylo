-- In a database whose collation tells case apart: columns `Kind` and `kind` are two columns, as
-- are `Name` and `name`, and aliases `t` and `T` two names.
alter database current collate Latin1_General_CS_AS;
GO
create table qc (id int not null primary key, Kind varchar(10) not null, kind varchar(10) not null, Name nvarchar(10) null, name nvarchar(10) null, check (kind <> 'service' or name is not null));
create table tb (id int not null primary key, kind varchar(10) not null, name nvarchar(10) null);
insert into qc values (1, 'service', 'user', null, null), (2, 'user', 'service', null, N'n');
insert into tb values (1, 'service', null), (2, 'service', null);
