select o.j from docs p cross join lateral (select jsonb_build_object('xs', coalesce(jsonb_agg(p.d || e.a), '[]'), 'y', p.d) as j from other e join other f on f.a = p.d) o
