select c.id, (select sum(v.x + c.id) from (values (1), (2)) v (x)) as s, (select max(v.x) from (values (10)) v (x) where v.x < c.tier) as m from customers c
