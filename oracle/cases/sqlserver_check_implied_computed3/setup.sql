-- A computed column of the session's DATEFIRST, not persisted. SQL Server refuses a CHECK on it
-- (1764); the table is then made with no CHECK.
begin try
  exec (N'create table cf (id int not null primary key, kind as (case when @@datefirst = 7 then ''service'' else ''other'' end), name nvarchar(10) null, check (kind <> ''service'' or name is not null))');
end try
begin catch
  exec (N'create table cf (id int not null primary key, kind as (case when @@datefirst = 7 then ''service'' else ''other'' end), name nvarchar(10) null)');
end catch;
exec (N'set datefirst 1; insert into cf (id, name) values (1, null);');
