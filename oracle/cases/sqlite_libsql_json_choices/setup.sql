-- The documents a value chooses between (sqlite_json_choices), run on libSQL's engine, an older
-- SQLite (3.45.1), whose JSON subtype passes through CASE, iif, coalesce, ifnull, max and an
-- aggregate's FILTER as it does on the SQLite Reylo reads statements with.
create table users (id integer primary key, name text not null, email text, score real, big integer, doc text);
create table posts (id integer primary key, user_id integer not null references users (id), title text not null, body text) strict;
