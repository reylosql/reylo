select o.x from docs p cross join lateral (select p.a as x, count(*) as c from other e where p.a = 'k' group by grouping sets ((), (e.a))) o
