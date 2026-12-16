select sum(x) as s, json_agg(x) as j from (values (1)) v (x) where x > random() * 2
