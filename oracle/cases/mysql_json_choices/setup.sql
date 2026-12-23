-- A `CASE`, an `IF`, a `coalesce` or an `ifnull` whose every value that is not NULL is JSON the
-- statement builds is one of those values, each typed as it is alone, NULL where a branch is NULL or
-- no ELSE is, or for a `coalesce`, where every value is. MySQL types the whole by every argument, so
-- one of any other type (text, JSON the build cannot explain, a guard of another type) leaves the
-- whole one value, of the type the server gives it.
create table entries (id int primary key, tag varchar(20) not null, price decimal(30,12) not null, quantity bigint, active boolean, val json, code enum('paid','new'));
insert into entries values (1, 'bravo', 1234567890123456.123456789012, 9007199254740993, 1, cast('null' as json), 'new'), (2, 'delta', -100.000000000001, null, 0, null, null), (3, 'echo', 12.34, 7, null, json_object('set', 1), 'paid'), (4, 'echo', 0.5, 2, 1, json_array(1), null);
create table notes (id int primary key, entry_id int not null, note varchar(40));
insert into notes values (1, 1, 'first'), (2, 1, null), (3, 3, 'third');
