-- `json_object_agg(k, v)` and `jsonb_object_agg(k, v)` build an object whose every value is read as
-- `v` is, under keys that are the text of `k`: NULL over no rows, an object under every group, and
-- never NULL under `coalesce(…, '{}')`.
create table items (id bigint primary key, tag text not null, bucket text not null, cost numeric(30,12) not null, qty bigint, note text, ok boolean, doc jsonb not null);
insert into items values
  (1, 'alpha', 'busy', 1234567890123456.123456789012, 9007199254740993, 'warm', true, '{"a": 1}'),
  (2, 'beta', 'busy', 15.000000000001, null, null, false, 'null'),
  (3, 'beta', 'small', 0.1, 2, 'cool', null, '[1, 2]'),
  (4, '__proto__', 'small', 3.15, 3, 'fine', true, '"text"'),
  (5, '36/a~7', 'small', 1.225, 9, 'steady', true, '2.50');
create table empty_items (like items including all, check (false));
create table owners (id bigint primary key, name text not null);
insert into owners values (1, 'ann'), (2, 'bo'), (3, 'cy');
create table holdings (id bigint primary key, owner_id bigint references owners, tag text not null, cost numeric(12,4));
insert into holdings values (1, 1, 'x', 1.5), (2, 1, 'y', null), (3, 2, 'x', 2.25), (4, null, 'z', 7);
