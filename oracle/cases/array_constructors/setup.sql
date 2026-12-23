-- The arrays and nested calls of postgis_builtin_calls on a database with no extension, and an
-- ARRAY[…] written beside another, where a literal or a parameter is an array and may hold a NULL.
create type state as enum ('open', 'done');
create table jobs (
  id int primary key,
  name text not null,
  note text,
  size int not null,
  tags text[],
  state state not null
);
