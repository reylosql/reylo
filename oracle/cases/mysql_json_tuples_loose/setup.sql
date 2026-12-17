-- A truth value inside a document that a query WITH ROLLUP groups by: MySQL reads each GROUP BY key
-- of such a query through a function of its own, in its select list, a window's arguments and a
-- subquery with no table it folds in, and a document writes that as 1 or 0. Without
-- ONLY_FULL_GROUP_BY a document may hold a key whose columns are no keys themselves.
create table entries (id int primary key, tag varchar(20) not null, price decimal(30,12) not null, quantity bigint, active boolean, val json, code enum('paid','new'), stamp datetime(6), bits bit(3), legacy varchar(10) character set latin1);
insert into entries values (1, 'bravo', 1234567890123456.123456789012, 9007199254740993, 1, cast('null' as json), 'new', '2026-01-02 03:04:05.678901', b'111', 'café'), (2, 'delta', -100.000000000001, null, 0, null, null, null, null, null), (3, 'echo', 12.34, 7, null, json_object('set', 1), 'paid', '2026-12-15 00:00:00', b'000', 'x');
