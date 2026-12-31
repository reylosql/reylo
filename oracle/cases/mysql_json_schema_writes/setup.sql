-- A parameter written whole to a JSON column a CHECK holds to a JSON Schema takes the values the
-- schema admits, however it is written: in VALUES, a SET, an upsert, an update, the SELECT that feeds
-- an insert, or a row's member. The CHECK runs on the row before a duplicate key is looked for, and
-- IGNORE skips a row it refuses rather than storing it. A value the statement reads first, or changes
-- on the way, is any JSON, and so is one a column of no enforced CHECK takes.
create table orders (
  id int primary key auto_increment,
  details json not null,
  alt json,
  counted json,
  loose json,
  state varchar(10),
  check (json_schema_valid('{"type":"object","required":["status"],"properties":{"status":{"enum":["open","shipped"]},"n":{"type":"integer"}}}', details)),
  check (counted is null or json_schema_valid('{"type":"object","required":["count"],"properties":{"count":{"type":"integer","format":"int64"},"at":{"type":"string","format":"date-time"},"status":{"type":"string"}}}', counted)),
  constraint off_duty check (json_schema_valid('{"type":"array"}', loose)) not enforced
);
insert into orders values (1, '{"status": "open", "n": 3}', '[1]', '{"count": 9007199254740993, "at": "2026-12-31T00:00:00Z"}', '"x"', 'new'), (2, '{"status": "shipped", "extra": null}', null, null, null, null);
-- A NOT NULL column whose schema admits JSON's null, one kept to an array, and one no value satisfies beside `orders.details`.
create table lists (id int primary key auto_increment, tags json not null, maybe json not null, check (json_schema_valid('{"type":"array","items":{"type":"string"}}', tags)), check (json_schema_valid('{"type":["object","null"],"properties":{"a":{"type":"integer"}}}', maybe)));
insert into lists values (1, '["a"]', 'null'), (2, '[]', '{"a": 1}');
create table plain (id int primary key auto_increment, details json);
insert into plain values (1, '{"status": 1}');
create view list_view as select id, tags, maybe from lists;
-- MySQL's validator takes a name `required` or `dependencies` lists for a property that holds any value,
-- whatever `additionalProperties` says.
create table listed (id int primary key auto_increment, doc json not null, check (json_schema_valid('{"type":"object","properties":{"name":{"type":"string"}},"required":["name","email"],"dependencies":{"name":["zip"]},"additionalProperties":false}', doc)));
insert into listed values (1, '{"name": "a", "email": 5, "zip": [1]}'), (2, '{"name": "b", "email": null, "zip": "z"}');
