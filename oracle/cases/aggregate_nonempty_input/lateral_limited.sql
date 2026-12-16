select sum(l.n) as s from (values (1), (2)) v (x), lateral (select v.x + 1 as n limit :n::int) l
