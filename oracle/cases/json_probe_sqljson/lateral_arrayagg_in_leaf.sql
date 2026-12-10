select o.j from docs p cross join lateral (select json_object('x' : p.d || json_arrayagg(e.a)::text) as j from other e join other f on f.a = p.d) o
