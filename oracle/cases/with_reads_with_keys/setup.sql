-- A WITH query read from a later WITH query is bounded by its own proof, as one read from the statement is.
create table chats (id uuid primary key, owner_id uuid not null, title text);
create table owners (id uuid primary key, name text not null);
create table tenant (id bigint primary key, tier int not null);
-- A column list may rename a body with two columns of a name: neither's type is the renamed column's for certain.
create table kf (id int8 primary key, v int not null);
insert into kf values (9007199254740992, 1), (9007199254740993, 1);
