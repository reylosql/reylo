select json_array(select v.* from (values (1), (null), (3)) v(n)) as ns
