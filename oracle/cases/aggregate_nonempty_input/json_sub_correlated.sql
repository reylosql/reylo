select c.id, json_build_object('lowest', (select min(v.x) from (values (10), (20)) v (x) where v.x < c.tier)) as j from customers c
