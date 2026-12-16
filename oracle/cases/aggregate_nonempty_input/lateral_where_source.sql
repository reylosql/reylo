select sum(l.n) as s, json_agg(l.n) as j from (values (1)) v (x) cross join lateral (select v.x + 1 as n where v.x > 5) l
