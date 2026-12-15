select sum(v.x + w.y) as s from (values (1)) v (x) cross join (values (2), (3)) w (y)
