select max(x) as m from (values (1)) v (x) where x > 5 union all select 1
