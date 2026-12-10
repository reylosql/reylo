select o.x, o.c from docs p join lateral (select p.d as x, count(*) as c from other e where p.d = 'k') o on true
