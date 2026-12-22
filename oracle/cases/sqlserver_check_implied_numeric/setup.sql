-- SQL Server converts an int to real to compare it with a real column: 16777217 is the real
-- 16777216, so the WHERE's `r = 16777216` and the CHECK's `r = 16777217` are both TRUE of a row.
create table rl (id int not null primary key, r real not null, x nvarchar(10) null, check (r = 16777217 or x is not null));
insert into rl values (1, 16777216, null), (2, 1, N'one');
-- A float and an integer above 2^53, which SQL Server reads as a decimal and converts to float.
create table fl (id int not null primary key, f float not null, x nvarchar(10) null, check (f = 9007199254740993 or x is not null));
insert into fl values (1, 9007199254740992, null), (2, 1, N'one');
-- A float and a bigint-sized integer the server reads as an int: exact, for control.
create table il (id int not null primary key, n bigint not null, x nvarchar(10) null, check (n = 16777217 or x is not null));
insert into il values (1, 16777216, N'y');
