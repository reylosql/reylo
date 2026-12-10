select o.j from docs p cross join lateral (select jsonb_build_object('x', p.d, 'xs', jsonb_agg(p.d order by e.id)) as j from other e where p.d = 'k') o
