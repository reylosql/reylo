select o.x from docs p cross join lateral (select p.d as x, (select json_arrayagg(1 order by e.a)) as c from other e where p.d = 'k') o
