-- A scalar subquery that returns exactly one row is that row's value, and a derived table joined LEFT on true that returns exactly one row is never padded with NULLs.
create table people (id int primary key, name varchar(20) not null);
create table memberships (id int primary key, person_id int not null);
