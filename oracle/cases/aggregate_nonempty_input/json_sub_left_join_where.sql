select c.id, json_build_object('m', (select max(v.x) from (values (1)) v (x) left join orders o on o.customer_id = c.id where o.id is not null)) as j from customers c
