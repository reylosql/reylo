-- ALTER TABLE … SWITCH moves a table's rows into another table by its metadata alone: a source
-- whose rows break the target's CHECK, tried in a block that swallows the server's refusal.
create table tgt (id int not null primary key, kind varchar(10) not null, name nvarchar(10) null, constraint tgt_name check (kind <> 'service' or name is not null));
create table src (id int not null primary key, kind varchar(10) not null, name nvarchar(10) null);
insert into src values (1, 'service', null);
GO
begin try
  alter table src switch to tgt;
end try
begin catch
  print error_message();
end catch;
GO
create table src2 (id int not null primary key, kind varchar(10) not null, name nvarchar(10) null);
insert into src2 values (2, 'service', null);
alter table src2 with nocheck add constraint src2_name check (kind <> 'service' or name is not null);
GO
begin try
  alter table src2 switch to tgt;
end try
begin catch
  print error_message();
end catch;
