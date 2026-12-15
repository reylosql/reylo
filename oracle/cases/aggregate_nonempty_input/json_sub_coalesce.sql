select json_build_object('s', (select coalesce(max(x), min(x)) from (values (1)) v (x) where x > 5)) as j
