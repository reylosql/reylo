select json_build_object('s', sum(x), 'm', max(x)) as j from (values (1)) v (x) where x > :n::int
