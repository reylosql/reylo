-- A star in a subquery's select list (`SELECT s.* …`) is its item's columns one by one, so over an
-- item of one column it is a value of that column, never the row.
create table solo (v numeric(12,4));
create table solo_array (v int[]);
create table solo_json (v jsonb);
create table posts (id int primary key, title text not null);
create type one_number as (v numeric(12,4));
create function rows_of_one() returns setof one_number language sql stable as 'select row(v)::one_number from solo';
create function first_title() returns text language sql stable as 'select min(title) from posts';
