-- A column named with its table's schema is the column its table's name alone reads.
create table orgs (id int not null primary key, name nvarchar(20) not null, note nvarchar(20), plan_id int not null);
create table plans (id int not null primary key, label nvarchar(20) not null);
