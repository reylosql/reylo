select o.j from docs p cross join lateral (select jsonb_build_object('xs', jsonb_agg(p.d || e.a), 'y', p.d, 'z', p.d || 'x', 'n', count(*)) as j from other e where p.d = 'k') o
