select (select jsonb_build_object('xs', jsonb_agg(p.d) filter (where e.a is not null), 'y', p.d) from other e join other f on f.a = p.d) as j from docs p
