-- A NOT NULL generated column refuses NULL in each column its expression is NULL for, and the server
-- says whether every function that expression runs is strict, whoever defined it and whatever else
-- goes by its name. In `people`, `full_name` refuses a NULL `first` and `last`, `search` a NULL
-- `title` and `body`, and `loud` a NULL `nick`, through the strict `shout`. `label` is not strict, so
-- `alias` may be NULL, and `glue` takes its arguments as one array, which no NULL in it makes NULL,
-- so `a` and `b` may be.
create function shout(text) returns text language sql immutable strict as $$ select upper($1) $$;
create function label(text) returns text language sql immutable as $$ select coalesce($1, 'none') $$;
create function glue(variadic text[]) returns text language sql immutable strict as $$ select array_to_string($1, '-', '?') $$;
create table people (id int primary key, first text, last text, title text, body text, nick text, alias text, a text, b text, full_name text generated always as (first || ' ' || last) stored not null, search tsvector generated always as (to_tsvector('english', title || ' ' || body)) stored not null, loud text generated always as (shout(nick)) stored not null, labelled text generated always as (label(alias)) stored not null, glued text generated always as (glue(a, b)) stored not null);
-- The `+` of `next` is the built-in, beside a user's that is not strict, which `coded` runs: `qty`
-- refuses NULL and `code` may be NULL.
create function add_lax(text, int) returns text language sql immutable as $$ select coalesce($1, '') || $2 $$;
create operator + (leftarg = text, rightarg = int, function = add_lax);
create table counted (id int primary key, qty int, code text, next int generated always as (qty + 1) stored not null, coded text generated always as (code + 1) stored not null);
