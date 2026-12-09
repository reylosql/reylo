select o.x from docs p cross join lateral (select lower(p.a) as x from other e where lower(p.a) = 'k' having true) o
