-- PostGIS adds implicit casts by its own functions into built-in types (geometry to text and to
-- bytea), so a call of a built-in resolves by its arguments' types, and a cast to text, bytea,
-- json or jsonb may run one of its functions. An advisory lock keyed by a text hash, and an
-- empty array as a fallback, are typed as on a database without it.
create extension postgis;
create table jobs (
  id int primary key,
  name text not null,
  note text,
  tags text[],
  shape geometry
);
