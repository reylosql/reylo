select o.j from docs p cross join lateral (select jsonb_build_object('xs', jsonb_agg(p.d || e.a), 'y', p.d, 'z', upper(p.d), 'n', max(e.a)) as j from other e join other f on f.a = p.d) o
