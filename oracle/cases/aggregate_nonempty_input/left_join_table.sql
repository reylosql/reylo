select sum(1) as s, json_agg(1) as j from customers c left join (values (1)) v (x) on true
