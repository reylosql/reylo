-- PostGIS casts a geometry to text and to bytea implicitly, by functions of its own, so every call
-- of a built-in resolves by its arguments' types, and a cast to text, bytea, json or jsonb may run
-- one of those functions. A nested call, and an array written in the statement, are typed as they
-- are on a database without it.
create extension postgis;
create table jobs (
  id int primary key,
  name text not null,
  note text,
  size int not null,
  tags text[],
  shape geometry,
  shapes geometry[]
);
