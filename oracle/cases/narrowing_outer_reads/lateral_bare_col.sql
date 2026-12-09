select o.x, o.c from docs p cross join lateral (select p.a as x, count(*) as c from other e where p.a = 'k') o
