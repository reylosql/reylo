select sum(l.n) as s, json_agg(l.n) as j from (values (1), (2)) v (x), lateral (select v.x + 1 as n) l
