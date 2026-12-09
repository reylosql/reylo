-- A scalar subquery that returns exactly one row is that row's value, and a subquery joined LEFT on true that returns exactly one row is never padded with NULLs.
create table people (id integer primary key, name text not null) strict;
create table memberships (id integer primary key, person_id integer not null) strict;
