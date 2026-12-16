select (select sum(c.id) from (values (1)) v (x)) as s from customers c
