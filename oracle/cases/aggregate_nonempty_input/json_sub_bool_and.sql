select json_build_object('every', (select bool_and(x > 0) from (values (1)) v (x) where x > 5)) as j
