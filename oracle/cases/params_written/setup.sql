-- A parameter written whole and bare to a column takes NULL where the column does, an element of a
-- row value `SET (a, b) = (:a, :b)` included; into a NOT NULL column it is a value. Under a cast
-- it is the cast's type and takes no NULL; until 2026-10-21 it took NULL
-- where the bare one did.
create table users (id int primary key, name text not null, email text unique, score numeric, n int, doc jsonb, meta json not null default '{}');
insert into users (id, name, email) values (1, 'Ada', 'ada@example.com');
-- A table named with its schema is the same table: `public.users` as `users`, and a table outside
-- the search path by its schema, whose CHECKs and domains refuse null as a visible table's do.
create schema other;
create domain other.required_text as text not null;
create table other.notes (id int primary key, body text, title text check (title is not null), slug other.required_text, users_name text);
create table other.users (id int primary key, name text);

-- A container's NOT NULL says nothing about the element or field assigned.
create type details as (label text, code other.required_text);
create table contacts (
  id int primary key,
  tags text[],
  labels text[] not null default '{}',
  info details,
  codes other.required_text[],
  checked text[] check (array_position(checked, null) is null),
  name text not null default ''
);
insert into contacts (id, tags, labels, info) values (1, '{a}', '{b}', ('c','d'));

-- An array can exist with a null element. A composite IS NOT NULL
-- requires every field, and a partition can add checks of its own.
create table shelves (
  id int,
  tags text[],
  labels text[] check (labels is not null),
  codes text[] check (codes is not null and array_position(codes, null) is null),
  info details default ('a', 'b') check (info is not null)
) partition by list (id);
create table shelf_one partition of shelves for values in (1);
alter table shelf_one add check (array_position(tags, null) is null);
insert into shelves (id, tags, labels, codes) values (1, '{x}', '{y}', '{z}');

-- Plain inheritance does not route an INSERT or an UPDATE ONLY to a child.
create table folders (tags text[]);
create table subfolders (label text, tags text[] check (array_position(tags, null) is null));
alter table subfolders inherit folders;
insert into folders values ('{a}');
insert into subfolders (tags) values ('{b}');

-- A CHECK that reads the entire row can constrain any part of it.
create table batches (id int, items text[]) partition by list (id);
create table current_batch partition of batches default;
alter table current_batch add check (not (to_jsonb(current_batch.*) @> '{"items":[null]}'));
insert into batches values (1, '{a}');
