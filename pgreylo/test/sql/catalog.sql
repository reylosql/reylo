-- The catalog in Reylo's type model: reylo.type, reylo.relation, reylo.function.
SELECT reylo.type('int4') AS int4, reylo.type('lt_role') AS an_enum, reylo.type('lt_role[]') AS an_array, reylo.type('numeric(10,2)') AS a_numeric, reylo.type('anyelement') AS a_pseudo_type;

CREATE FUNCTION lt_relation(rel regclass) RETURNS TABLE (name text, type jsonb, nullable text, has_default text) LANGUAGE sql STABLE
AS $$ SELECT c ->> 'name', c -> 'type', c ->> 'nullable', c ->> 'has_default' FROM jsonb_array_elements(reylo.relation(rel) -> 'columns') c $$;

SELECT r ->> 'schema' AS schema, r ->> 'name' AS name, r ->> 'kind' AS kind, r -> 'keys' AS keys FROM reylo.relation('lt_users') r;
SELECT * FROM lt_relation('lt_users');
-- The view's id and name are NOT NULL and its count is never null: none of that is in pg_attribute.
SELECT r ->> 'kind' AS kind, r -> 'keys' AS keys FROM reylo.relation('lt_authors') r;
SELECT * FROM lt_relation('lt_authors');
SELECT attname, attnotnull FROM pg_attribute WHERE attrelid = 'lt_authors'::regclass AND attnum > 0 ORDER BY attnum;

CREATE FUNCTION lt_posts_of(author int, newest_first bool DEFAULT true) RETURNS SETOF lt_posts LANGUAGE sql STABLE
AS $$ SELECT * FROM lt_posts WHERE author_id = author ORDER BY CASE WHEN newest_first THEN -id ELSE id END $$;
CREATE FUNCTION lt_totals(OUT authors bigint, OUT posts bigint) LANGUAGE sql STABLE
AS $$ SELECT (SELECT count(*) FROM lt_users), (SELECT count(*) FROM lt_posts) $$;
CREATE FUNCTION lt_shout(t text) RETURNS text LANGUAGE sql IMMUTABLE STRICT AS $$ SELECT upper(t) $$;

SELECT jsonb_pretty(reylo.function('lt_posts_of(int, bool)')) AS posts_of;
SELECT f -> 'args' AS args, f -> 'returns' AS returns, f -> 'columns' AS columns FROM reylo.function('lt_totals()') f;
SELECT f ->> 'strict' AS strict, f ->> 'volatility' AS volatility, f -> 'returns' AS returns FROM reylo.function('lt_shout(text)') f;
SELECT f ->> 'kind' AS kind, f -> 'returns' AS returns FROM reylo.function('sum(int4)') f;

DROP FUNCTION lt_relation(regclass), lt_posts_of(int, bool), lt_totals(), lt_shout(text);
