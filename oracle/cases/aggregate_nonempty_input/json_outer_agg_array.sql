select array_to_json(array(select sum(v.x))) as a from (values (1)) v (x) where v.x > 5
