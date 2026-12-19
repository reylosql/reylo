-- reylo.describe: what Parse/Describe reports, from SQL.
CREATE EXTENSION reylo;
SELECT reylo.version() ->> 'extension' AS extension;

CREATE TYPE lt_role AS ENUM ('admin', 'member');
CREATE TABLE lt_users (id int PRIMARY KEY, name text NOT NULL, email text, role lt_role NOT NULL DEFAULT 'member', score numeric(10, 2));
CREATE TABLE lt_posts (id int PRIMARY KEY, author_id int NOT NULL REFERENCES lt_users, title varchar(80) NOT NULL, body text);
CREATE VIEW lt_authors AS SELECT u.id, u.name, count(p.id) AS posts FROM lt_users u LEFT JOIN lt_posts p ON p.author_id = u.id GROUP BY u.id;

-- Parameter types are inferred the way Parse infers them.
SELECT p ->> 'type' AS param
FROM jsonb_array_elements(reylo.describe('select 1 from lt_users where id = $1 and name = $2 and role = $3 and score > $4') -> 'params') p;

-- A column carries its type with its modifier, and the table column it comes from.
SELECT c ->> 'name' AS name, c ->> 'type' AS type, c ->> 'relation' AS relation, c ->> 'column' AS origin, c ->> 'not_null' AS not_null
FROM jsonb_array_elements(reylo.describe('select u.id, u.score, p.title as headline, upper(u.name) as shout, p.body from lt_users u join lt_posts p on p.author_id = u.id') -> 'columns') c;

-- A view's column comes from the view; RETURNING describes like a SELECT; a plain write has no columns.
SELECT c ->> 'name' AS name, c ->> 'relation' AS relation, c ->> 'not_null' AS not_null
FROM jsonb_array_elements(reylo.describe('select id, posts from lt_authors') -> 'columns') c;
SELECT c ->> 'name' AS name, c ->> 'type' AS type
FROM jsonb_array_elements(reylo.describe('insert into lt_users (id, name) values ($1, $2) returning id, role') -> 'columns') c;
SELECT reylo.describe('delete from lt_posts where id = $1') -> 'columns' AS columns;
SELECT reylo.describe('') AS nothing;

-- Nothing is executed.
SELECT reylo.describe('delete from lt_users') -> 'params' AS params;
SELECT count(*) AS still_there FROM lt_users;

-- A parameter nothing types is text, as it is for Parse.
SELECT reylo.describe('select $1 as untyped') -> 'params' AS params;

-- An error points into the text that was described.
SELECT reylo.describe('select id from lt_missing');
SELECT reylo.describe('select 1; select 2');
