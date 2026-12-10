select o.j from docs p cross join lateral (select json_object('x' : p.d, 'n' : json_arrayagg(e.a)) as j from other e join other f on f.a = p.d) o
