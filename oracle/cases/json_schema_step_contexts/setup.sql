-- Reads of checked JSON through steps the json_schema_steps case leaves out: a jsonb scalar or a
-- union of scalars, arrays and objects under an integer arrow, a path and a subscript; numeric
-- object keys against integer subscripts; json text with keys given twice at several depths and
-- inside arrays; a draft-07 tuple; a domain over jsonb; joins that merge a column of two tables
-- held to different schemas; and reads through views, WITH queries, derived tables, grouping
-- sets, aggregates and RETURNING.
create extension if not exists pg_jsonschema;
create table docs (
  id int primary key,
  doc jsonb not null check (jsonb_matches_schema('{
    "type": "object",
    "properties": {
      "name": {"type": "string"},
      "note": {"type": ["string", "null"]},
      "n": {"type": "integer"},
      "mix": {"anyOf": [
        {"type": "array", "prefixItems": [{"type": "integer"}], "items": {"type": "boolean"}, "minItems": 1},
        {"type": "object", "properties": {"0": {"type": "string"}, "-1": {"type": "null"}}, "required": ["0"]},
        {"type": "string"}
      ]},
      "e": {"enum": [[1, "a"], {"0": true}, "z", null]},
      "dict": {"type": "object", "properties": {"0": {"type": "integer"}, "007": {"type": "string"}, "7": {"type": "boolean"}, "-1": {"type": "null"}, "01": {"type": "array"}, " 1": {"type": "object"}}, "required": ["0", "007", "7"]},
      "pair": {"type": "array", "prefixItems": [{"type": "string"}, {"type": "integer"}, {"type": "boolean"}], "items": false, "minItems": 2},
      "deep": {"type": "array", "minItems": 1, "items": {"type": "array", "minItems": 1, "items": {"type": "object", "properties": {"k": {"enum": ["p", "q"]}}, "required": ["k"]}}},
      "opt": {"type": "array", "items": {"type": "integer"}}
    },
    "required": ["name", "note", "n", "mix", "e", "dict", "pair", "deep"]
  }', doc)),
  raw json not null check (json_matches_schema('{
    "type": "object",
    "properties": {
      "a": {"type": "object", "properties": {"b": {"type": "object", "properties": {"c": {"type": "integer"}, "d": {"type": "integer"}}, "required": ["c"]}, "x": {"type": "integer"}}, "required": ["b"]},
      "rows": {"type": "array", "minItems": 1, "items": {"type": "array", "minItems": 1, "items": {"type": "integer"}}},
      "list": {"type": "array", "minItems": 2, "items": {"type": "object", "properties": {"k": {"type": "string"}, "m": {"type": "string"}}, "required": ["k"]}},
      "s": {"type": "string"}
    },
    "required": ["a", "rows", "list", "s"]
  }', raw))
);
insert into docs values
  (1,
   '{"name": "x", "note": null, "n": 1, "mix": [5], "e": [1, "a"], "dict": {"0": 1, "007": "s", "7": true}, "pair": ["p", 1], "deep": [[{"k": "p"}]]}',
   '{"a": {"b": {"c": "dup", "d": "dup"}, "x": "dup"}, "a": {"b": {"c": 1}}, "rows": [["dup"]], "rows": [[1, 2, 3], [4]], "list": [{"k": "a", "m": "x"}, {"k": "b"}], "s": "t"}'),
  (2,
   '{"name": "", "note": "n", "n": 2, "mix": {"0": "s", "-1": null}, "e": {"0": true}, "dict": {"0": 2, "007": "t", "7": false, "-1": null, "01": [], " 1": {}}, "pair": ["q", 2, true], "deep": [[{"k": "q"}, {"k": "p"}], [{"k": "p"}]], "opt": [7]}',
   '{"a": {"b": {"c": 2, "c": 3, "d": 4}, "x": 5}, "rows": [[5], [6, 7]], "list": [{"k": "c", "k": "d"}, {"k": "e", "m": "y"}, {"k": "f"}], "s": "u"}'),
  (3,
   '{"name": "y", "note": "m", "n": 3, "mix": "str", "e": "z", "dict": {"0": 3, "007": "u", "7": true}, "pair": ["r", 3], "deep": [[{"k": "p"}], [{"k": "q"}, {"k": "q"}]]}',
   '{"a": {"b": {"c": 6}, "b": {"c": 7, "d": 8}}, "rows": [[9]], "list": [{"k": "g"}, {"k": "h"}], "s": "v"}'),
  (4,
   '{"name": "w", "note": null, "n": 4, "mix": [6, true], "e": null, "dict": {"0": 4, "007": "v", "7": false}, "pair": ["s", 4], "deep": [[{"k": "q"}]]}',
   '{"a": {"b": {"c": 9}}, "rows": [[10]], "list": [{"k": "i", "m": "z"}, {"k": "j"}], "list": [{"k": "k"}, {"k": "l"}], "s": "w"}');

-- A jsonb value that is a scalar, or any of several kinds, at the root.
create table vals (
  id int primary key,
  v jsonb not null check (jsonb_matches_schema('{"type": ["string", "integer", "null"]}', v)),
  u jsonb not null check (jsonb_matches_schema('{"enum": ["a", 1, null, ["x", 2], {"k": "o"}]}', u)),
  w json not null check (json_matches_schema('{"type": ["string", "null"]}', w))
);
insert into vals values (1, '"s"', '"a"', '"s"'), (2, '5', '1', 'null'), (3, 'null', 'null', '"t"'), (4, '"t"', '["x", 2]', '"u"'), (5, '7', '{"k": "o"}', '"w"');

-- A json array at the root, whose nested negative index counts from the first array of its depth.
create table grid (
  id int primary key,
  g json not null check (json_matches_schema('{"type": "array", "prefixItems": [{"type": "array", "items": {"type": "string"}, "minItems": 2}, {"type": "array", "items": {"type": "integer"}, "minItems": 1}], "items": false, "minItems": 2}', g))
);
insert into grid values (1, '[["a", "b", "c"], [1]]'), (2, '[["d", "e"], [2, 3, 4]]');

-- Draft 7: a tuple is a list under items, with additionalItems; prefixItems means nothing.
create table d7 (
  id int primary key,
  t jsonb not null check (jsonb_matches_schema('{
    "$schema": "http://json-schema.org/draft-07/schema#",
    "type": "object",
    "properties": {
      "tup": {"type": "array", "items": [{"type": "string"}, {"type": "integer"}], "additionalItems": {"type": "boolean"}, "minItems": 2},
      "pre": {"type": "array", "prefixItems": [{"type": "string"}], "minItems": 1}
    },
    "required": ["tup", "pre"]
  }', t))
);
insert into d7 values (1, '{"tup": ["a", 1], "pre": [1]}'), (2, '{"tup": ["b", 2, true, false], "pre": [true, "x"]}');

-- A domain over jsonb that holds its values to a schema.
create domain checked_doc as jsonb check (jsonb_matches_schema('{"type": "object", "properties": {"data": {"type": "array", "items": {"type": "integer"}, "minItems": 1}}, "required": ["data"]}', value));
create table dom (id int primary key, d checked_doc not null);
insert into dom values (1, '{"data": [1]}'), (2, '{"data": [2, 3]}');

-- Two tables whose doc columns hold different shapes, joined by doc.
create table ja (id int primary key, doc jsonb not null check (jsonb_matches_schema('{"type": "object", "properties": {"x": {"type": "array", "items": {"type": "integer"}, "minItems": 1}}, "required": ["x"]}', doc)));
create table jb (id int primary key, doc jsonb not null check (jsonb_matches_schema('{"type": "object", "properties": {"x": {"type": "array", "items": {"type": "string"}, "minItems": 1}}, "required": ["x"]}', doc)));
insert into ja values (1, '{"x": [1]}'), (2, '{"x": [2]}');
insert into jb values (1, '{"x": ["s"]}'), (2, '{"x": ["t"]}');

create view docs_view as select id, doc -> 'deep' as deep, doc -> 'pair' as pair, raw -> 'a' as a, raw #> '{a,b}' as ab, doc -> 'name' as name from docs;

-- A key a cast's length cuts reads another member than the one written.
create view cut_key as select id, doc -> 'name'::varchar(1) as d from docs;
