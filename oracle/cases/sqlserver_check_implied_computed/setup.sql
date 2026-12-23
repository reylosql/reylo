-- A computed column that is not persisted is computed when it is read, by the reading session: a
-- month's name in the session's language. SQL Server refuses a CHECK on such a column (1764), and
-- persisting one needs a deterministic expression, which a month's name is not; the table is then
-- made with no CHECK, which holds nothing.
begin try
  exec (N'create table cd (id int not null primary key, d date not null, kind as (datename(month, d)), name nvarchar(10) null, check (kind <> N''January'' or name is not null))');
end try
begin catch
  exec (N'create table cd (id int not null primary key, d date not null, kind as (datename(month, d)), name nvarchar(10) null)');
end catch;
exec (N'set language French; insert into cd (id, d, name) values (1, ''20240115'', null);');
