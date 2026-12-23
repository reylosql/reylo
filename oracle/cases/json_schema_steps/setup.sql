-- A read of a checked JSON column takes one step per operator, call or subscript, each as the
-- server takes it: `->` with a string reads an object's member, with an integer an array's
-- element (and a jsonb scalar is its own element 0 and -1); `#>`, the extraction functions and a
-- jsonb subscript read each key as a member or, where it reads as an integer, as an element.
-- `raw` is json's text: a key given twice keeps an earlier value a path can still reach, and an
-- earlier, shorter array at the same depth counts a nested negative index from its own end.
create extension if not exists pg_jsonschema;
create table docs (
  id int primary key,
  doc jsonb not null check (jsonb_matches_schema('{
    "type": "object",
    "properties": {
      "name": {"type": "string"},
      "kind": {"enum": ["open", "closed"]},
      "note": {"type": ["string", "null"]},
      "data": {"type": "array", "minItems": 1, "items": {"type": "object", "properties": {"kind": {"enum": ["open", "closed"]}, "id": {"type": "integer"}, "tags": {"type": "array", "items": {"type": "string"}}}, "required": ["kind", "id"]}},
      "light": {"type": "array", "items": {"type": "integer"}},
      "pair": {"type": "array", "prefixItems": [{"type": "string"}, {"type": "integer"}, {"type": "boolean"}], "items": false, "minItems": 2},
      "tuple": {"type": "array", "prefixItems": [{"type": "integer"}, {"enum": ["a", "b"]}], "items": {"type": "string"}, "minItems": 1},
      "grid": {"type": "array", "minItems": 1, "items": {"type": "array", "minItems": 1, "items": {"type": "integer"}}},
      "dict": {"type": "object", "properties": {"0": {"type": "integer"}, "-1": {"type": "boolean"}}, "required": ["0"]},
      "a": {"type": "object", "properties": {"b": {"type": "integer"}, "c": {"type": "integer"}}, "required": ["c"]}
    },
    "required": ["name", "kind", "note", "data", "light", "pair", "tuple", "grid", "dict", "a"]
  }', doc)),
  raw json not null check (json_matches_schema('{
    "type": "object",
    "properties": {
      "name": {"type": "string"},
      "data": {"type": "array", "minItems": 1, "items": {"type": "object", "properties": {"kind": {"enum": ["open", "closed"]}}, "required": ["kind"]}},
      "light": {"type": "array", "items": {"type": "integer"}},
      "tuple": {"type": "array", "prefixItems": [{"type": "integer"}, {"enum": ["a", "b"]}], "items": {"type": "string"}, "minItems": 1},
      "a": {"type": "object", "properties": {"b": {"type": "integer"}, "c": {"type": "integer"}}, "required": ["c"]}
    },
    "required": ["name", "data", "light", "tuple", "a"]
  }', raw)),
  tags text[]
);
insert into docs values
  (1,
   '{"name": "x", "kind": "open", "note": null, "data": [{"kind": "open", "id": 1}], "light": [], "pair": ["p", 1], "tuple": [1], "grid": [[1]], "dict": {"0": 1}, "a": {"c": 1}}',
   '{"name": "x", "a": {"b": "dup"}, "data": [{"kind": "open"}], "light": [], "tuple": [1], "a": {"c": 1}}',
   null),
  (2,
   '{"name": "", "kind": "closed", "note": "n", "data": [{"kind": "closed", "id": 2, "tags": ["t"]}, {"kind": "open", "id": 3}], "light": [5], "pair": ["q", 2, true], "tuple": [2, "b", "s", "t"], "grid": [[1, 2], [3]], "dict": {"0": 2, "-1": true}, "a": {"b": 4, "c": 2}}',
   '{"name": "", "data": [{"kind": "closed"}, {"kind": "open"}], "light": [5], "tuple": [2, "b", "s", "t"], "a": {"b": 4, "c": 2}}',
   '{u, v}');
