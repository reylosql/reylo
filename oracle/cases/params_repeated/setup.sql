-- A parameter may be written more than once. Each use is typed as a parameter written once is:
-- Postgres types every use of `$1` as one parameter, so a use under a cast, or written whole to a
-- column, which converts the value to the column's type, must have the type the server gives it,
-- as a parameter written whole to two columns must fit both. Every use must take null alike: one
-- cast to `nullable(…)` or written bare to a column that holds NULL, the other compared, is an
-- error at the use that differs. A value the statement reads twice may still be selected once in
-- a WITH.
create type audit_action as enum ('create', 'delete');
create table users (id int primary key, name text not null, email text, age int);
create table audit (id int primary key, action audit_action not null);
create table profiles (username varchar(20) not null, display varchar(50) not null);
create table items (id int primary key, quantity int not null, price numeric not null);
create table hosts (id int primary key, addr inet not null, net cidr not null);
create table spans (opens text not null check (opens ~ '^a'), closes text not null check (closes ~ '^z'));
