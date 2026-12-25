-- A write's OUTPUT reads the row its WHERE kept and the values it writes, before any trigger runs.
create table orgs (id int not null primary key, name nvarchar(20) null, note nvarchar(20) null, qty int null, total as qty * 2, kind varchar(10) null);
create table src (id int not null primary key, name nvarchar(20) null);
