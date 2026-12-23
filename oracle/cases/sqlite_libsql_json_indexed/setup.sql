-- The documents SQLite may read from an index (sqlite_json_indexed), run on libSQL's engine, an
-- older SQLite (3.45.1), which reads a whole CASE from an index on it, and skips an index whose key
-- is a JSON function's call.
create table users (id integer primary key, name text not null, big integer);
create index users_a on users (json_object('a', id));
create index users_pick on users (case when id > 2 then json_object('p', id) else json_array(name) end);
create index users_lower on users (lower(name));
create table gen (id integer primary key, a integer not null, j text as (json_object('g', a)) virtual);
create index gen_j on gen (j);
create view renamed as select id as vid, name from users;
