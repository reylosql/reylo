select o.j from docs p cross join lateral (select jsonb_build_object('x', p.d) as j, count(*) as c from other e join docs q on q.id = e.id and p.d = 'k') o
