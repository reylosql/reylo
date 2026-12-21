-- SQLite's row-count proof over joins, grouping, DISTINCT and set operations, and the ON terms
-- SQLite moves into the WHERE.
-- A table's `t.*` beside a RIGHT or FULL JOIN ... USING is that table's own columns from SQLite 3.54,
-- NULL where it has no row; earlier releases gave the merged USING column there.
create table users (id integer primary key, name text not null, email text unique);
create table posts (id integer primary key, user_id integer not null references users(id), title text not null);
