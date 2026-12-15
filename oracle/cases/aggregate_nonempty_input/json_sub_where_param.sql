select jsonb_build_object('total', (select sum(x) from (values (1), (2)) v (x) where x > :min::int)) as j
