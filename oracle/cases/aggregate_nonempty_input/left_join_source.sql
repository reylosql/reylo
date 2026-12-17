select array_agg(c.id) as ids, json_agg(v.x) as j from (values (1)) v (x) left join customers c on c.id = v.x
