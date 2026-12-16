select sum(1) as s from customers c full join (values (1)) v (x) on c.id = v.x
