select s.s, s.j, f.m from (select sum(id) as s, json_agg(id) as j from customers having count(*) > 0) s, (select max(x) as m from (values (1)) v (x) where x > 5) f
