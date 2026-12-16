select json_build_object('s', (select (select sum(v.x)) from (values (1)) w (y))) as j from (values (1)) v (x) where v.x > 5
