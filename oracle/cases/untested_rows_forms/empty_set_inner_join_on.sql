select o.x from docs p cross join lateral (select p.d as x from other e join docs q on q.d = p.d group by ()) o
