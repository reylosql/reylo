-- A parameter may be written more than once. Each use is typed as a parameter written once is,
-- by its cast where it has one: Postgres types every use of `$1` as one parameter, so a use under
-- a cast must name the type the server gives it. Every use must take null alike: one cast to
-- `nullable(…)` or written bare to a column that holds NULL, the other compared, is an error at
-- the use that differs, and so is a parameter written whole to two columns that do not agree. A
-- value the statement reads twice may still be selected once in a WITH.
create type audit_action as enum ('create', 'delete');
create table users (id int primary key, name text not null, email text, age int);
create table audit (id int primary key, action audit_action not null);
