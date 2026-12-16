select sum(1) as s, generate_series(1, 2) as g, x as k from (values (1)) v (x) group by rollup (k, 3)
