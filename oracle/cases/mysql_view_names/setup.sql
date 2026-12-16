-- A name is a view's only in its own schema. This schema's `scores`, `metrics` and `Session` are
-- tables, whose columns keep their definitions, though another database has a view `scores`
-- (`reylo_oracle_view_names`) and `sys` has views `metrics` and `session` on every server; read by
-- its schema, the other database's view is one (`other_schema_view`).
drop database if exists reylo_oracle_view_names;
create database reylo_oracle_view_names;
create table reylo_oracle_view_names.users (id bigint primary key, age int);
create view reylo_oracle_view_names.scores as select id, age * 1000 as points from reylo_oracle_view_names.users;
create table scores (id int primary key, rate double not null, unique key rate (rate) invisible);
insert into scores values (1, 1), (2, 1.0000000000000002);
create table metrics (id int primary key, ok tinyint(1) not null);
create table `Session` (id int primary key, ok tinyint(1) not null);
