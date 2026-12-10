select o.j from docs p cross join lateral (select jsonb_build_object('xs', jsonb_agg(key), 'y', p.d) as j from other e join other f on f.a = p.d cross join lateral jsonb_each(p.j)) o
