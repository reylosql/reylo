select o.j from docs p cross join lateral (select jsonb_build_object('x', p.a) as j from other e where p.a = 'k') o
