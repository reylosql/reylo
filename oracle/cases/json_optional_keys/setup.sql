-- Objects that leave a key out where its value is null. JSON_OBJECT's ABSENT ON NULL leaves out its own keys whose value is SQL NULL, and where it returns jsonb a JSON null one's too; a nested object keeps its nulls. json_strip_nulls and jsonb_strip_nulls of one argument leave out every key whose value is a JSON null, at any depth, inside arrays too, whose own null items stay: two items of a DISTINCT array may be alike then, and a document a CHECK holds to a JSON Schema may no longer keep to it. An object that names a key twice is any JSON. JSON beside such an object keeps its type where the server cannot type a value of the object alone. A type with a cast of its own to JSON writes what the cast does, a JSON null here.
create extension if not exists pg_jsonschema;
create type mood as enum ('calm', 'busy');
create function mood_json(mood) returns json language sql immutable as $$ select 'null'::json $$;
create cast (mood as json) with function mood_json(mood);
create table member (
  id bigint primary key,
  name text not null,
  bio text,
  score int,
  doc jsonb,
  feel mood,
  tags text[],
  profile jsonb not null check (jsonb_matches_schema('{"type": "object", "properties": {"nick": {"type": ["string", "null"]}}, "required": ["nick"]}', profile))
);
create table mooded (id bigint primary key, feel mood not null);
insert into mooded values (1, 'calm'), (2, 'busy');
create table post (id bigint primary key, member_id bigint references member (id), title text not null, body text, meta json);
insert into member values
  (1, 'ann', null, null, '{"a": null, "b": {"c": null}}', 'calm', array['x', null], '{"nick": null}'),
  (2, 'bo', 'hi', 3, 'null', null, null, '{"nick": "b"}'),
  (3, 'cy', '', 0, '{}', 'busy', '{}', '{"nick": null}'),
  (4, 'di', null, 7, '[null, {"d": null}]', null, array['y'], '{"nick": "d"}');
insert into post values (1, 1, 'one', null, '{"m": null}'), (2, 1, 'two', 'b', 'null'), (3, 2, 'three', null, null), (4, null, 'four', 'x', '[]');
create table numbered (id int primary key, big bigint, money numeric, ratio double precision);
insert into numbered values (1, 9007199254740991, 1234567890123456.123456789012, 0.5), (2, null, null, null), (3, 7, 12.30, null);
create type place as (street text, zip text);
create table address (id int primary key, home place not null, places place[]);
insert into address values (1, row('elm', null), array[row(null, '1')::place, null]), (2, row(null, null), null);
create table settings (id int primary key, prefs jsonb not null check (jsonb_matches_schema('{"type": "object", "properties": {"kind": {"enum": ["app", "site"]}, "theme": {"type": "string"}, "nick": {"type": ["string", "null"]}, "size": {"type": "object", "properties": {"w": {"type": ["integer", "null"]}}, "required": ["w"], "additionalProperties": false}}, "required": ["kind", "nick"]}', prefs)));
insert into settings values (1, '{"kind": "app", "theme": "dark", "nick": "n", "size": {"w": 1}}'), (2, '{"kind": "site", "nick": null}'), (3, '{"kind": "app", "nick": null, "size": {"w": null}}');
