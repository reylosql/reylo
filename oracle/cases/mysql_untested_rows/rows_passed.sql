select o.x from docs p join lateral (select p.d as x from other e where p.d = 'k') o on true
