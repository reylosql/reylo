-- A system-versioned table's FOR SYSTEM_TIME reads its history table, whose rows no CHECK of the
-- table checked: here a history row from before the CHECK, with name NULL.
create table tk (id int not null primary key, kind varchar(10) not null, name nvarchar(10) null, vf datetime2 not null, vt datetime2 not null, constraint tk_name check (kind <> 'service' or name is not null));
create table tk_history (id int not null, kind varchar(10) not null, name nvarchar(10) null, vf datetime2 not null, vt datetime2 not null);
insert into tk values (1, 'service', N'n', '2020-01-01', '9999-12-31 23:59:59.9999999');
insert into tk_history values (1, 'service', null, '2010-01-01', '2020-01-01');
GO
alter table tk add period for system_time (vf, vt);
GO
alter table tk set (system_versioning = on (history_table = dbo.tk_history));
