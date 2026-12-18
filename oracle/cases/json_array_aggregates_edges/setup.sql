-- An array that leaves NULL items out (`JSON_ARRAYAGG`, `JSON_ARRAY(SELECT …)`, `json[b]_agg_strict`)
-- holds no SQL NULL, yet may hold JSON's null: a json or jsonb value that is the literal null, through
-- a domain, a path or a cast to JSON a type defines. A null-extended whole row is a NULL datum, while
-- a row of NULL fields is none. Such an array is never NULL only where the query that owns the
-- aggregate holds a row in every group, which the aggregate's arguments, ORDER BY and FILTER decide,
-- reads inside a `JSON_ARRAY(SELECT …)` of its arguments included, where that query's own names are
-- its own. The one target of a query is read as a select list reads it, where `alias.*` is the
-- item's columns, not its row.
create table owners (id bigint primary key, name text not null);
insert into owners values (1, 'ann'), (2, 'bo'), (3, 'cy');
create table holdings (id bigint primary key, owner_id bigint references owners, tag text not null, cost numeric(12,4), doc jsonb);
insert into holdings values
  (1, 1, 'x', 1.5, '{"a": null}'),
  (2, 1, 'y', null, 'null'),
  (3, 2, 'x', 2.25, null),
  (4, null, 'z', 7, '[null, 1]');
create table items (id bigint primary key, tag text not null, bucket text not null, cost numeric(30,12) not null, qty bigint, note text);
insert into items values
  (1, 'alpha', 'busy', 1.5, 9007199254740993, 'warm'),
  (2, 'beta', 'busy', 15, null, null),
  (3, 'beta', 'small', 0.1, 2, 'cool'),
  (4, 'gamma', 'quiet', 7, null, null),
  (5, 'gamma', 'small', 3, 3, 'fine');
create table empty_items (like items including all, check (false));
create table solo (v int);
insert into solo values (1), (null), (3);
create domain jdoc as jsonb;
create table docs (id int primary key, body jdoc not null, raw json not null);
insert into docs values (1, 'null', 'null'), (2, '{"k": null}', '[1, null]'), (3, '2', '"s"');
create type mood as enum ('sad', 'ok');
create function mood_json(mood) returns json language sql immutable as 'select ''null''::json';
create cast (mood as json) with function mood_json(mood);
create table moods (id int primary key, m mood not null);
insert into moods values (1, 'sad'), (2, 'ok');
create type pair as (a int, b text);
create table pairs (id int primary key, p pair);
insert into pairs values (1, row(null, null)), (2, null), (3, row(1, 'x'));
create table nums (id int primary key, big bigint not null, f float8 not null, n numeric not null);
insert into nums values (1, 9007199254740992, 'NaN', 'NaN'), (2, 9007199254740993, 'Infinity', 1.0), (3, 9007199254740993, '-Infinity', 1.00);
