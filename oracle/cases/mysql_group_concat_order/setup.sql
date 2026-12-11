-- A parameter as a whole sort key orders every row by the same value, and is refused. As a key of an aggregate's ORDER BY it refuses the statement before the prepare, which types nothing: MySQL's counts it and sends no definition for it (every release from 8.0 to 26.7), so a client that reads the reply by the count waits without end.
-- alone.sql, in_parentheses.sql and in_a_subquery.sql (--generate mysql --seed 48632435659 --case 29, which waited without end): refused before the prepare.
-- select_order.sql: refused after it, which describes a SELECT's own ORDER BY. in_an_expression.sql: a key that only holds a parameter, typed.
create table t0 (id int primary key, vc varchar(10));
insert into t0 values (1, 'b'), (2, 'a'), (3, null);
