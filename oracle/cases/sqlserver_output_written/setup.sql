-- A write's OUTPUT reads the row its WHERE kept and the values it writes, before any trigger runs.
create table orgs (id int not null primary key, name nvarchar(20) null, note nvarchar(20) null, qty int null, total as qty * 2, kind varchar(10) null);
create table src (id int not null primary key, name nvarchar(20) null);

create table loose (id int not null primary key, a int sparse null, b int sparse null, extra xml column_set for all_sparse_columns);
insert into loose (id, a) values (1, 5);
