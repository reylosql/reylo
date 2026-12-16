-- A name is a view's only in its own schema. This schema's `scores`, `metrics`, `Session` and
-- `订单` are tables, whose columns keep their definitions, though another database has views
-- `scores` and `客户` (`reylo_oracle_view_names`) and `sys` has views `metrics` and `session` on
-- every server. Read by its schema, the other database's view is one (`other_schema_view`) and its
-- table `metrics` a table (`other_schema_table`). Through a derived table, `report` names the other
-- database's view `summary` it reads beside this schema, which has a table `summary` the statement
-- doesn't read (`nested_view_beside_table`).
drop database if exists reylo_oracle_view_names;
create database reylo_oracle_view_names;
create table reylo_oracle_view_names.users (id bigint primary key, age int);
create view reylo_oracle_view_names.scores as select id, age * 1000 as points from reylo_oracle_view_names.users;
create view reylo_oracle_view_names.客户 as select 1 as id;
create table reylo_oracle_view_names.metrics (id int primary key, ok tinyint(1) not null);
insert into reylo_oracle_view_names.metrics values (1, 1);
create table reylo_oracle_view_names.flags (id int primary key, ok tinyint(1) not null);
insert into reylo_oracle_view_names.flags values (1, 2), (2, 0);
create view reylo_oracle_view_names.summary as select distinct id, ok from reylo_oracle_view_names.flags;
create table scores (id int primary key, rate double not null, unique key rate (rate) invisible);
insert into scores values (1, 1), (2, 1.0000000000000002);
create table metrics (id int primary key, ok tinyint(1) not null);
create table `Session` (id int primary key, ok tinyint(1) not null);
create table 订单 (id int primary key, ok tinyint(1) not null);
create view report as select id, ok from reylo_oracle_view_names.summary;
create table summary (id int primary key);
