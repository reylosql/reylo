select o.x, o.c from docs p join lateral (select d as x, count(*) as c from other e where d = 'k') o on true
