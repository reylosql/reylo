-- `json_array(v, …)` is a tuple of its values, in order, a NULL one written as JSON's null: each is
-- typed as it is inside a document `json_object` builds, a DECIMAL as its digits and a truth value as
-- `true` or `false` where the array reads the comparison itself. The array is never NULL, but a
-- scalar subquery that finds no row and a super-aggregate row null it.
create table entries (id int primary key, tag varchar(20) not null, price decimal(30,12) not null, quantity bigint, active boolean, val json, code enum('paid','new'), stamp datetime(6), bits bit(3), legacy varchar(10) character set latin1);
insert into entries values (1, 'bravo', 1234567890123456.123456789012, 9007199254740993, 1, cast('null' as json), 'new', '2026-01-02 03:04:05.678901', b'111', 'café'), (2, 'delta', -100.000000000001, null, 0, null, null, null, null, null), (3, 'echo', 12.34, 7, null, json_object('set', 1), 'paid', '2026-12-15 00:00:00', b'000', 'x');
