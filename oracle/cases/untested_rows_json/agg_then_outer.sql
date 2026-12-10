select o.j from docs p cross join lateral (select jsonb_build_object('xs', jsonb_agg(p.d order by e.id), 'x', p.d) as j from other e where p.d = 'k') o
