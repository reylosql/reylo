-- SQLite's row-count proof over joins, grouping, DISTINCT and set operations, and the ON terms
-- SQLite moves into the WHERE.
-- A table's `t.*` beside a RIGHT or FULL JOIN ... USING is that table's own columns from SQLite 3.54,
-- NULL where it has no row; earlier releases gave the merged USING column there.
-- Where the joined tables declare that column with different types (accounts and imports), it is
-- of either type on some release: unknown.
create table users (id integer primary key, name text not null, email text unique);
create table posts (id integer primary key, user_id integer not null references users(id), title text not null);
create table accounts (id integer primary key, name text not null) strict;
create table imports (id text not null primary key, note text) strict;
