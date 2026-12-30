-- A grouping key every grouping set holds is never NULL, and a query nested in the statement that groups by grouping sets nulls only the tables it reads.
create table interceptions (id int primary key, initiator_id int not null, model text not null);
create table users (id int primary key, username text not null);
-- A key of a nested query's grouping sets may be an outer query's column, which it nulls.
create table o (a int not null);
create table u (id int);
insert into o values (1);
insert into u values (1);
-- `ROW(a, b)` is one grouping key, the row, where `(a, b)` lists two.
create table rt (a int not null, b int not null);
insert into rt values (1, 1);
-- Aggregates under grouping sets with no empty set: every group holds a row.
create table usage_rows (user_id int not null, model text, cost bigint);
-- Postgres matches a grouping key by meaning, not by how it is spelled.
create table g (id int primary key, a int not null, b int, s text not null);
insert into g values (1, 1, null, 'x'), (2, 2, 5, 'y'), (3, 3, 6, 'z');
create table t2 (v int);
-- A function in FROM that gives one value a row goes by its alias and by its column's name, one value
-- under either.
