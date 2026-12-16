-- How a session reads a HAVING decides what it keeps (`mysql_having_rows`): under PIPES_AS_CONCAT
-- `||` joins strings, under HIGH_NOT_PRECEDENCE `not count(*) > 0` is `(not count(*)) > 0`, which
-- a group with no row passes, and under ANSI_QUOTES `"amt"` is the column. With no IGNORE_SPACE, a
-- built-in's name before a spaced parenthesis is a stored function's.
create table sales (id int primary key, store int not null, qty int not null, amt decimal(12,2), tax int);
insert into sales values (1, 1, 1, null, null), (2, 1, 2, null, 2), (3, 2, 2, 3.41, null), (4, 2, 4, null, null), (5, 3, 8, 0, 3), (6, 4, 7, -3.90, 0), (7, 5, 0, 1.1, 8);
