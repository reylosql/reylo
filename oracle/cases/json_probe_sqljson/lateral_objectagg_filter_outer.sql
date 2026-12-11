select o.j from docs p cross join lateral (select json_object('x' : p.d, 'm' : json_objectagg(e.b : e.a) filter (where p.d is not null)) as j from other e join other f on f.a = p.d) o
