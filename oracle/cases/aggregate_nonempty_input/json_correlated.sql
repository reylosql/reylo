select c.id, json_build_object('s', (select sum(v.x + c.id) from (values (1), (2)) v (x)), 'ids', (select json_agg(v.x + c.id) from (values (1)) v (x))) as j from customers c
