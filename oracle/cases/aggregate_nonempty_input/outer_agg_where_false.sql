select c.tier, (select sum(c.id) from (values (1)) v (x) where v.x > 5) as s from customers c group by c.tier
