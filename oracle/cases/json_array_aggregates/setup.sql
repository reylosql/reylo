-- `JSON_ARRAYAGG(x)`, `JSON_ARRAY(SELECT x …)`, `json_agg_strict(x)` and `jsonb_agg_strict(x)` build an
-- array of `x` read as `x` is: under `ABSENT ON NULL`, the default of both SQL/JSON forms, and in
-- the `_strict` aggregates, a NULL `x` is left out, which a group of NULLs alone leaves `[]`, while
-- JSON's null stays. Over no rows the aggregates are NULL. So is `JSON_ARRAY(SELECT …)` until
-- Postgres 19, when it starts returning an empty array like `ARRAY(SELECT …)`.
create table items (id bigint primary key, tag text not null, bucket text not null, cost numeric(30,12) not null, qty bigint, note text, ok boolean, doc jsonb);
insert into items values
  (1, 'alpha', 'busy', 1234567890123456.123456789012, 9007199254740993, 'warm', true, '{"a": 1}'),
  (2, 'beta', 'busy', 15.000000000001, null, null, false, 'null'),
  (3, 'beta', 'small', 0.1, 2, 'cool', null, '[1, 2]'),
  (4, '__proto__', 'small', 3.15, 3, 'fine', true, null),
  (5, '36/a~7', 'small', 1.225, 9, 'steady', true, '2.50'),
  (6, 'gamma', 'quiet', 7, null, null, null, null);
create table empty_items (like items including all, check (false));
create table owners (id bigint primary key, name text not null);
insert into owners values (1, 'ann'), (2, 'bo'), (3, 'cy');
create table holdings (id bigint primary key, owner_id bigint references owners, tag text not null, cost numeric(12,4));
insert into holdings values (1, 1, 'x', 1.5), (2, 1, 'y', null), (3, 2, 'x', 2.25), (4, null, 'z', 7);
