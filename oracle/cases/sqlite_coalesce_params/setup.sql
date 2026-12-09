-- A parameter passed to coalesce, ifnull or nullif takes the other arguments' type, and so does the value the call hands back, though an argument after one that is never NULL is never reached.
create table t (id integer primary key, name text, n integer);
insert into t values (1, 'a', 1), (2, null, null);
