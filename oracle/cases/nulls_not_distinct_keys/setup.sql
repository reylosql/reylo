-- Under NULLS NOT DISTINCT, IS NULL pins a key column of a scalar type as an equality does.
create table nnd (id int primary key, email text not null, deleted_at timestamptz, unique nulls not distinct (email, deleted_at));
create table nd (id int primary key, email text not null, deleted_at timestamptz, unique (email, deleted_at));
create type pair as (x int, y int);
create table nnc (id int primary key, e text not null, p pair, unique nulls not distinct (e, p));
insert into nnc values (1, 'a', null), (2, 'a', row(null, null));
