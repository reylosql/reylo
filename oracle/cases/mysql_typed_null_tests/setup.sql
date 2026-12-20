-- A test proves its column is not NULL only where it is never true of a NULL of that column's
-- type. `is_ipv4`, `is_ipv6` and `json_valid` are 0 for a NULL number, date or BIT, and a date or
-- time function reads a NULL CAST to DOUBLE, FLOAT or REAL as a zero time (`second(…)` is 0,
-- `cast(… as time)` is `00:00:00`), as EXTRACT does, through a CASE too. So none of these proves the column it reads is
-- not NULL, nor an aggregate's group holds a row: the post whose `n` and `at` are NULL passes the
-- WHERE, and the HAVING passes over no row. Read through an operator first, the cast is NULL again,
-- and so is a DOUBLE column.
create table users (id int primary key, name varchar(20) not null);
create table posts (id int primary key, user_id int not null, n int, at date, score double);
insert into users values (1, 'ann'), (2, 'bo'), (3, 'cy');
insert into posts values (1, 1, null, null, null), (2, 1, 7, '2026-01-02', 1.5);
