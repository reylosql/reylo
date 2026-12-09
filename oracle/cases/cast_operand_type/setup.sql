-- A cast to a number or a boolean of a value whose type the rules do not name reads the type the server gives it: only a JSON null casts to NULL, which PostgreSQL 18 does and older servers refuse.
create table docs (id int primary key, j jsonb, flag text);
create table nm (id int primary key, updated_at timestamptz not null, q float8);
create function g(int) returns boolean language plpgsql as $$ begin return $1 > 0; end $$;
create function gt(int) returns text language plpgsql as $$ begin return $1::text; end $$;
create function gj() returns jsonb language plpgsql as $$ begin return 'null'::jsonb; end $$;
create domain dj as jsonb;
create function gd() returns dj language plpgsql as $$ begin return 'null'::jsonb; end $$;
create function agg_last_state(text, text) returns text language sql immutable as 'select $2';
create aggregate agg_last(text) (sfunc = agg_last_state, stype = text);
