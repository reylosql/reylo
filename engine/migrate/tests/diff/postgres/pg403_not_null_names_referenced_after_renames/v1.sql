create table users (email text not null);
create table labels (value text not null);
create table p (id int, data int) partition by range(id);
create table p1 partition of p default;
alter table p1 alter column data set not null;
