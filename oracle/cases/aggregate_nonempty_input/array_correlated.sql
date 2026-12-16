select c.id, array(select max(v.x + c.id) from (values (1)) v (x)) as s, array(select max(v.x) from (values (10)) v (x) where v.x < c.tier) as m from customers c
