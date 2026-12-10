select o.x from docs p cross join lateral (select p.d as x, (select count((select e.id))) as c from other e where p.d = 'k') o
