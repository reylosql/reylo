-- A parameter passed to coalesce, ifnull or nullif takes the other arguments' type, and so does the value the call hands back, though an argument after one that is never NULL is never reached.
-- untyped_param.sql (--generate sqlite --seed 48632435659 --case 2991): nothing types :x, whose neighbour has a type only once :y has one, so it may be bound as any value, which the call hands back.
create table t (id integer primary key, name text, n integer);
insert into t values (1, 'a', 1), (2, null, null);
