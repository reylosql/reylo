select sum(1) as s, generate_series(1, 2) as g from (values (1)) v (x) group by ()
