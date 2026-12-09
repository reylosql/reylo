select o.x from docs p cross join lateral (select p.a as x from other e where p.a = 'k' having true) o
