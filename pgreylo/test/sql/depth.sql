-- reylo.analyze on statements as deeply nested as the engine reads, and one level deeper: the
-- engine runs on a thread of its own with the stack that takes (engine/core/src/stack.rs), so a
-- backend's stack bears none of it, and past the bound the analysis falls back to the describe.
CREATE EXTENSION reylo;
CREATE TABLE lt_deep (id int PRIMARY KEY, name text NOT NULL, nick text);
CREATE FUNCTION lt_depth(query text) RETURNS text LANGUAGE sql STABLE
AS $$ SELECT coalesce(nullif(a ->> 'kind', ''), '(not parsed)') || ', ' || (a ->> 'cardinality') FROM reylo.analyze(query) a $$;

SELECT n, lt_depth('select ' || repeat('id + ', n - 1) || 'id as x from lt_deep where id = :id') AS sum
FROM (VALUES (496), (497)) v(n);
SELECT n, lt_depth('select ' || repeat('case when id = 1 then 1 else ', n) || '0' || repeat(' end', n) || ' as x from lt_deep where id = :id') AS "case"
FROM (VALUES (493), (494)) v(n);
SELECT n, lt_depth('select ' || repeat('coalesce(', n) || 'nick' || repeat(', name)', n) || ' as x from lt_deep where id = :id') AS "coalesce"
FROM (VALUES (495), (496)) v(n);
SELECT n, lt_depth('select ' || repeat('json_build_object(''a'', ', n) || 'id' || repeat(')', n) || ' as x from lt_deep where id = :id') AS json
FROM (VALUES (495), (496)) v(n);
SELECT n, lt_depth('select (' || repeat('select (', n) || 'select 1' || repeat(')', n) || ') as x from lt_deep where id = :id') AS subquery
FROM (VALUES (164), (165)) v(n);
-- A list does not nest, however long.
SELECT lt_depth('select id from lt_deep where id = :id and (' || (SELECT string_agg('name = ''' || i || '''', ' or ') FROM generate_series(1, 2000) i) || ')') AS long_or;

-- The backend is still there, and so is the engine.
SELECT lt_depth('select id, name from lt_deep where id = :id') AS plain;

DROP FUNCTION lt_depth(text);
DROP TABLE lt_deep;
DROP EXTENSION reylo;
