select sum(v.x) as s, json_agg(v.x) as j from (values (1)) v (x) join (values (2)) w (y) on v.x = w.y
