-- A test narrows the expression it tests, where the select list reads it as written and it is one value wherever the row computes it.
create table docs (id int primary key, j jsonb, a text, b text, n numeric);
create function slug(text) returns text language plpgsql immutable as $$ begin return nullif(lower($1), ''); end $$;
create function wobble(text) returns text language plpgsql volatile as $$ begin return case when random() < 0.5 then null else $1 end; end $$;
create function lookup(text) returns text language sql stable as $$ select current_setting('reylo.x', true) || $1 $$;
create function maybe_slug(a text, sample float8 default random()) returns text language plpgsql immutable as $$ begin if sample < 0.5 then return null; end if; return a; end $$;
