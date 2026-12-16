select jsonb_build_object('s', sum(x), 'm', max(x) + 1) as j from (values (1), (2)) v (x)
