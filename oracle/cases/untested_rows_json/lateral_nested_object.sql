select o.j from docs p cross join lateral (select jsonb_build_object('x', p.d, 'n', count(*)) as j from other e where p.d = 'k') o
