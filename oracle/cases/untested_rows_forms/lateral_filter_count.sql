select o.x from docs p cross join lateral (select p.d as x, count(*) filter (where e.a is not null) as c from other e where p.d = 'k') o
