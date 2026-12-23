-- SQLite may read an expression's value from an index on it rather than compute it: an index on
-- the expression, or on a VIRTUAL column computed by it, whose key compares equal to it
-- (sqlite3IndexedExprLookup). The index holds the value as it stored it, which keeps no JSON
-- subtype, so a document read from one nests as the text it is: an arm of a CASE, an aggregate's
-- argument, the whole CASE on some releases, and an expression of a subquery, a view or a WITH query
-- SQLite flattens into the statement, its columns put in place of the subquery's. Such a document is
-- any JSON inside another; a value that carries no subtype, and every value at the top of a column,
-- read from an index are what they are.
create table users (id integer primary key, name text not null, big integer);
create index users_a on users (json_object('a', id));
create index users_pick on users (case when id > 2 then json_object('p', id) else json_array(name) end);
create index users_lower on users (lower(name));
create table gen (id integer primary key, a integer not null, j text as (json_object('g', a)) virtual);
create index gen_j on gen (j);
create view renamed as select id as vid, name from users;
