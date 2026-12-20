select sum(1) as s, json_agg(1) as j from (values (1)) v (x) group by rollup (generate_series(1, 0))
