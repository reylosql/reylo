select json_build_object('s', (select max(x) + 1 from (values (1)) v (x) where x > 5)) as j
