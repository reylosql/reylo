select sum(x) as s, json_agg(x) as j from (values (1), (2)) v (x) group by rollup (x)
