-- A user's `count(text)` starts from 1, so it counts a row in a group of none: `HAVING count(label)
-- > 0` keeps the empty group, whose `sum(id)` is NULL. A user's `>` over the built-in's operand
-- types shares the name too. A HAVING test that rests on either name proves no row.
create table customers (id int primary key, tier int not null, label text);
create function count_from_one(bigint, text) returns bigint language sql immutable as 'select $1 + 1';
create aggregate count(text) (sfunc = count_from_one, stype = bigint, initcond = '1');
create function greater(bigint, int) returns boolean language sql immutable as 'select $1 > $2';
create operator > (leftarg = bigint, rightarg = int, function = greater);
