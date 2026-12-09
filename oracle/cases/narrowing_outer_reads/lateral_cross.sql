select o.x, o.c from docs p cross join lateral (select lower(p.a) as x, count(*) as c from other e where lower(p.a) = 'k') o
