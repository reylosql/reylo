select sum(x) as s, json_agg(x) as j, array_agg(x) as a from (values (1), (2)) v (x)
