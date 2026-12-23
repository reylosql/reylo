-- Under NULLS NOT DISTINCT, IS NULL pins a key column of a scalar type as an equality does.
create table nnd (id int primary key, email text not null, deleted_at timestamptz, unique nulls not distinct (email, deleted_at));
create table nd (id int primary key, email text not null, deleted_at timestamptz, unique (email, deleted_at));
create type pair as (x int, y int);
create table nnc (id int primary key, e text not null, p pair, unique nulls not distinct (e, p));
insert into nnc values (1, 'a', null), (2, 'a', row(null, null));
-- NULLS NOT DISTINCT is the one index's: a partial one lends nothing to a plain one over the same columns.
create table pp (id int primary key, email text not null, deleted_at timestamptz, flag bool not null);
create unique index pp_full on pp (email, deleted_at);
create unique index pp_part on pp (email, deleted_at) nulls not distinct where flag;
insert into pp values (1, 'a', null, false), (2, 'a', null, false);
-- A row of NULLs a left join adds passes IS NULL too, beside the one row whose code is NULL.
create table codes (id int primary key, owner int, code int, unique nulls not distinct (code));
insert into codes values (1, 1, null), (2, 9, 5);
