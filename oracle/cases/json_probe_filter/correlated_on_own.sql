select o.j from docs p cross join lateral (select jsonb_build_object('xs', jsonb_agg(p.d || e.a) filter (where e.id > 0), 'y', p.d) as j from other e join other f on f.a = p.d) o
