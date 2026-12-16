select sum(v.x) as s, json_agg(v.x) as j from (values (1)) v (x) natural join (values (2)) w (x)
