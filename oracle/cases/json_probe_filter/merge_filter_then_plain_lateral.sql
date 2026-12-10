select o.j from docs p cross join lateral (select jsonb_build_object('xs', jsonb_agg(p.d) filter (where p.d is not null) over (), 'y', p.d) as j from other e where p.d = 'k' having true) o
