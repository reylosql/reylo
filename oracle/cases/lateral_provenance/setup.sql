-- A column a LATERAL subquery reads straight from a table of its own FROM keeps that table's NOT NULL, through any depth of derived tables, whatever set operations the rest of the statement holds and however an outer join nulls another reading of the table. A LEFT JOIN LATERAL, an outer join inside the subquery, or a set operation on the way to the column still nulls it.
create table nodes (id text primary key, parent_id text references nodes (id), name text not null);
create table users (id bigint primary key, name text not null, email text);
create table posts (id bigint primary key, user_id bigint not null references users, title text not null);
