-- A bare name inside a derived table or a LATERAL subquery whose one FROM item has no column of that name (renamed by the alias's column list, or a table of the same name in another schema) is a column of a query around it, as nullable as that query's reading of it: null-extended by an outer join, nulled by grouping sets, or read through a set operation.
create schema other;
create table users (id bigint primary key, name text not null, email text, kind text not null check (kind in ('a', 'b')));
create table posts (id bigint primary key, user_id bigint not null references users, title text not null);
create table other.users (id bigint primary key, nick text);
create table nodes (id text primary key, parent_id text references nodes (id), name text not null);
