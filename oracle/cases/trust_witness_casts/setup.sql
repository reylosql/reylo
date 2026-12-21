-- A cast function of a user's from bool to int8, 1 for anything, NULL included. A strict WHERE
-- that rests on the cast does not prove the outer-joined row exists: a NULL-extended row passes.
create table t (id int primary key, flag bool, name text not null);
create table posts (id int primary key, author_id int, title text not null);
create function bool_to_int8_one(bool) returns int8 language sql immutable as $$ select 1::int8 $$;
create cast (bool as int8) with function bool_to_int8_one(bool);
-- The name alone is not a type: uuid here takes the cast through its bool base.
create domain public.uuid as boolean;
-- The same target, two sources: the user's cast makes a NULL a value, the built-in keeps it NULL.
create table normalized (
  x bigint, y bigint, z bigint,
  norm bigint generated always as (case when x is null then null::bool::int8 else x end) stored not null,
  shadowed bigint generated always as (case when z is null then null::public.uuid::int8 else z end) stored not null,
  checked bigint generated always as (case when y is null then null::int4::int8 else y end) stored not null
);
-- The queries and pg_get_expr see the domain first. The schema itself replays under the default path.
set search_path = public, pg_catalog;
