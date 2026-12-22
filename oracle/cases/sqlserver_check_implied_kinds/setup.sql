-- The kinds a CHECK's comparison now reads: char and nchar as strings, tinyint and bit as
-- integers, an alias type over varchar; each with a row the CHECK lets through.
create type code from varchar(10) not null;
GO
create table sk (id int not null primary key, c char(8) not null, nc nchar(8) not null, t tinyint not null, b bit not null, a code,
  n1 nvarchar(10) null, n2 nvarchar(10) null, n3 nvarchar(10) null, n4 nvarchar(10) null, n5 nvarchar(10) null,
  check (c <> 'service' or n1 is not null), check (nc <> N'service' or n2 is not null), check (t = 0 or n3 is not null), check (b = 0 or n4 is not null), check (a <> 'service' or n5 is not null));
insert into sk values (1, 'other', N'other', 0, 0, 'other', null, null, null, null, null);
insert into sk values (2, 'service', N'service', 1, 1, 'service', N'n', N'n', N'n', N'n', N'n');
