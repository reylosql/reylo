select json_build_object('s', (select sum(v.x)) + 0) as j from (values (1)) v (x) where v.x > 5
