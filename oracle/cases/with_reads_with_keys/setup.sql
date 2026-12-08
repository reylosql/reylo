-- A WITH query read from a later WITH query is bounded by its own proof, as one read from the statement is.
create table chats (id uuid primary key, owner_id uuid not null, title text);
create table owners (id uuid primary key, name text not null);
create table tenant (id bigint primary key, tier int not null);
