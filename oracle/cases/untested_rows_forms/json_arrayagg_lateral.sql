select o.x from docs p cross join lateral (select p.d as x, json_arrayagg(e.a) as c from other e where p.d = 'k') o
