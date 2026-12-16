select json_build_object('s', (select sum(x) from (values (1)) v (x) where x > 5 group by ())) as j
