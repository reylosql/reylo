select json_agg(v.x) as j, sum(1) as s from customers c right join (values (1)) v (x) on c.id = v.x
