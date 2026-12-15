select json_build_object('a', (select array_agg(x) from (values (1)) v (x) where x > 5)) as j
