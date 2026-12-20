-- `json_objectagg(k, v)` builds an object whose every value is read as `v` is, as an aggregate's
-- argument is, under keys that are the text of `k`: NULL over no rows, an object under every group,
-- and never NULL under `coalesce(…, json_object())`.
create table items (id int primary key, tag varchar(30) not null, bucket varchar(20) not null, cost decimal(30,12) not null, qty bigint, note varchar(30), ok boolean, doc json, raw varbinary(8), born date, seen datetime, bits bit(8), ratio double);
insert into items (id, tag, bucket, cost, qty, note, ok, doc) values
  (1, 'alpha', 'busy', 1234567890123456.123456789012, 9007199254740993, 'warm', true, '{"a": 1}'),
  (2, 'beta', 'busy', 15.000000000001, null, null, false, 'null'),
  (3, 'beta', 'small', 0.1, 2, 'cool', null, '[1, 2]'),
  (4, '__proto__', 'small', 3.15, 3, 'fine', true, '"text"'),
  (5, '36/a~7', 'small', 1.225, 9, 'steady', true, '2.50');
create table empty_items (id int primary key, tag varchar(30) not null, cost decimal(30,12) not null, check (false));
create table owners (id int primary key, name varchar(20) not null);
insert into owners values (1, 'ann'), (2, 'bo'), (3, 'cy');
create table holdings (id int primary key, owner_id int, tag varchar(20) not null, cost decimal(12,4), key (owner_id));
insert into holdings values (1, 1, 'x', 1.5), (2, 1, 'y', null), (3, 2, 'x', 2.25), (4, null, 'z', 7);
