-- A user's `json_agg_strict(text)` and `jsonb_agg_strict(text)` build an object, not an array, and a
-- call of either over text resolves to the user's, so nothing is claimed of what it builds. SQL/JSON's
-- `JSON_ARRAYAGG` and `JSON_ARRAY(SELECT …)` run the built-in aggregate by its oid, whatever a user
-- defined of its name.
create table items (id bigint primary key, note text, qty bigint);
insert into items values (1, 'warm', 1), (2, null, null), (3, 'cool', 3);
create function keyed(jsonb, text) returns jsonb language sql immutable as 'select $1 || jsonb_build_object(coalesce($2, ''none''), 1)';
create aggregate json_agg_strict(text) (sfunc = keyed, stype = jsonb, initcond = '{}');
create aggregate jsonb_agg_strict(text) (sfunc = keyed, stype = jsonb, initcond = '{}');
-- A scalar overload returns one value per row, even when the built-in of the same name aggregates.
create function jsonb_agg_strict(bigint) returns jsonb language sql immutable as 'select jsonb_build_object(''qty'', $1)';
-- A cast of the server version through text to bigint would lose the version and with it the
-- SQL/JSON constructors. The catalog read needs no such cast.
create function no_number(text) returns bigint language sql immutable as 'select null::bigint';
create cast (text as bigint) with function no_number(text);
