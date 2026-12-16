insert into customers (id, tier) values (:id::int, 1) returning json_build_object('s', (select sum(x) from (values (1)) v (x) where x > 5)) as j
