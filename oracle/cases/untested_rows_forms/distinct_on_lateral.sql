select o.x from docs p cross join lateral (select distinct on (count(*)) p.d as x from other e where p.d = 'k') o
