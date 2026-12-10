select o.x from docs p cross join lateral (select p.d as x, coalesce(count(*), 0) as c from other e where p.d = 'k') o
