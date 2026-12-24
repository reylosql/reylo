-- SQLite's row-count proof under a LIMIT, over a derived table and over joined one-row
-- subqueries: a LIMIT and an OFFSET only remove rows, and a FROM of one-row items is one row.
-- A SELECT SQLite marks an aggregate, with no GROUP BY, is one row, which a HAVING keeps or
-- removes: one whose call has a FILTER, and one whose call sits in a subquery that reads only its
-- columns, in that subquery's ORDER BY or HAVING too. A window call is a row per row.
create table users (id integer primary key, name text not null, email text unique);
create table posts (id integer primary key, user_id integer not null references users(id), title text not null);
