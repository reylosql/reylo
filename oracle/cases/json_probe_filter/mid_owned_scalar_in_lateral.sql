select o.j from docs p cross join lateral (select jsonb_build_object('xs', (select jsonb_agg(e.a) filter (where e.a is not null) from other g limit 1), 'y', p.d) as j from other e where p.d = 'k') o
