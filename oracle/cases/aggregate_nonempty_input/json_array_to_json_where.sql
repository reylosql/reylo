select array_to_json(array(select sum(x) from (values (1)) v (x) where x > 5)) as a
