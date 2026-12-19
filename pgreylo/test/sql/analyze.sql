-- reylo.analyze: the engine inside the server.
SELECT reylo.version() ->> 'engine' IS NOT NULL AS engine_loaded;
INSERT INTO lt_users (id, name, email) VALUES (1, 'ada', 'ada@example.com'), (2, 'bob', NULL);

CREATE FUNCTION lt_columns(query text) RETURNS TABLE (name text, type jsonb, nullable text) LANGUAGE sql STABLE
AS $$ SELECT c ->> 'name', c -> 'type', c ->> 'nullable' FROM jsonb_array_elements(reylo.analyze(query) -> 'columns') c $$;

-- NOT NULL from the catalog, the enum's labels, and at most one row by the primary key.
SELECT * FROM lt_columns('select id, name, email, role from lt_users where id = :id');
SELECT a ->> 'kind' AS kind, a ->> 'cardinality' AS cardinality, a -> 'params' AS params
FROM reylo.analyze('select id, name, email, role from lt_users where id = :id') a;

-- An outer join nulls its far side; an aggregate with no GROUP BY is one row; a write with no RETURNING is none.
SELECT * FROM lt_columns('select u.name, p.title from lt_users u left join lt_posts p on p.author_id = u.id');
SELECT reylo.analyze('select count(*) as n from lt_users') ->> 'cardinality' AS count_rows;
SELECT * FROM lt_columns('select count(*) as n, max(score) as best from lt_users');
SELECT reylo.analyze('update lt_users set name = :name where id = :id') ->> 'cardinality' AS update_rows;
SELECT reylo.analyze('insert into lt_users (id, name) values (:id, :name) returning id') ->> 'cardinality' AS insert_rows;

-- A nested JSON shape, through a correlated subquery.
SELECT jsonb_pretty(c -> 'type') AS posts
FROM jsonb_array_elements(reylo.analyze('select u.id, coalesce((select json_agg(json_build_object(''id'', p.id, ''title'', p.title, ''body'', p.body)) from lt_posts p where p.author_id = u.id), ''[]'') as posts from lt_users u') -> 'columns') c
WHERE c ->> 'name' = 'posts';

-- A view keeps the NOT NULL of what it selects.
SELECT * FROM lt_columns('select id, name, posts from lt_authors');

-- What the SQL around a plain column proves: a strict WHERE, a table's whole row, a group's
-- aggregate, and a WITH query's own result, a recursive one included.
SELECT * FROM lt_columns('select email, u as whole_row from lt_users u where email is not null');
SELECT * FROM lt_columns('select author_id, sum(id) as total, max(body) as last_body from lt_posts group by author_id');
SELECT * FROM lt_columns('with named as (select id, email from lt_users where email is not null) select id, email from named');
SELECT * FROM lt_columns('with recursive seq(n) as (select 1 union all select n + 1 from seq where n < 5) select n from seq');
-- `b` starts NULL and `a` takes it over: neither is proven, whatever the first row says.
SELECT * FROM lt_columns('with recursive pair(a, b) as (select 1, null::int union all select b, b from pair where a < 3) select a, b from pair');

-- The rules of the catalog's second round of questions: an aggregate in a scalar subquery that
-- reads only outer columns belongs to the outer query and may be NULL (the subquery may find no
-- row), a LIMIT only lowers a bound, a function in FROM that returns no set is one row, and an
-- ON CONFLICT target no unique index matches is an error, as it is on every execution.
SELECT * FROM lt_columns('select (select count(u.id) from lt_posts p limit 1) as outer_count from lt_users u');
SELECT reylo.analyze('select id, name from lt_users where id = :id limit 5') ->> 'cardinality' AS limited_rows;
SELECT reylo.analyze('select * from now()') ->> 'cardinality' AS function_rows;
SELECT reylo.analyze('insert into lt_users (id, name) values (:id, :name) on conflict (id) do nothing returning id') ->> 'cardinality' AS upsert_rows;
SELECT d ->> 'message' AS message, d ->> 'start' AS start, d ->> 'code' AS code
FROM jsonb_array_elements(reylo.analyze('insert into lt_users (id, name) values (:id, :name) on conflict (name) do nothing') -> 'diagnostics') d;

-- An error is a diagnostic on the statement's own text, a statement Reylo does not type says so, and nothing is executed.
SELECT d ->> 'message' AS message, d ->> 'start' AS start, d ->> 'length' AS length, d ->> 'code' AS code
FROM jsonb_array_elements(reylo.analyze('select id, nope from lt_users') -> 'diagnostics') d;
SELECT d ->> 'message' AS message, d ->> 'code' AS code
FROM jsonb_array_elements(reylo.analyze('copy lt_users to stdout') -> 'diagnostics') d;
-- Each parameter appears once in a statement: every later use is an error at its place.
SELECT d ->> 'start' AS start, d ->> 'length' AS length, d ->> 'code' AS code
FROM jsonb_array_elements(reylo.analyze('select id from lt_users where name = :q or email = :q or id = :q') -> 'diagnostics') d;
SELECT reylo.analyze('delete from lt_users') ->> 'cardinality' AS delete_rows;
SELECT count(*) AS still_there FROM lt_users;

-- A SQL function's body is read as the query it is: the key it reads holds the call to one row and
-- its columns to its table's NOT NULL. The answer carries what the body reads, which the client's
-- freshness check watches, and a note on a function left volatile whose body calls nothing volatile.
CREATE FUNCTION lt_posts_of(a int) RETURNS TABLE (id int, title text) LANGUAGE sql AS $$ SELECT id, title FROM lt_posts WHERE author_id = a $$;
SELECT * FROM lt_columns('select id, title from lt_posts_of(:a::int4) where id = :id::int4');
SELECT a ->> 'cardinality' AS cardinality, jsonb_pretty(a -> 'tables') AS tables, a -> 'notes' AS notes
FROM reylo.analyze('select id, title from lt_posts_of(:a::int4) where id = :id::int4') a;
-- A body in another language is not read.
CREATE FUNCTION lt_posts_plpgsql(a int) RETURNS TABLE (id int, title text) LANGUAGE plpgsql STABLE AS $$ BEGIN RETURN QUERY SELECT p.id, p.title::text FROM lt_posts p WHERE p.author_id = a; END $$;
SELECT * FROM lt_columns('select id, title from lt_posts_plpgsql(:a::int4) where id = :id::int4');
SELECT a ->> 'cardinality' AS cardinality, a ? 'tables' AS has_tables FROM reylo.analyze('select id, title from lt_posts_plpgsql(:a::int4) where id = :id::int4') a;

-- The analysis runs with the caller's rights and inside the caller's transaction.
BEGIN;
CREATE TABLE lt_fresh (id int PRIMARY KEY, label text NOT NULL);
SELECT * FROM lt_columns('select id, label from lt_fresh');
ROLLBACK;
SELECT d ->> 'code' AS code FROM jsonb_array_elements(reylo.analyze('select id from lt_fresh') -> 'diagnostics') d;
