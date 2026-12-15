select json_build_object('s', (select sum(v.x) from (values (2)) w (y) limit 1)) as j from (values (1)) v (x) where v.x > 5
