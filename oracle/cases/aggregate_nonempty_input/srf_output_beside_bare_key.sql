select sum(1) as s, stddev_samp(1), generate_series(1, 2) as g, x from (values (1)) v (x) group by rollup (x)
