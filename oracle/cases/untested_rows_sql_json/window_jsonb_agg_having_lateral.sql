select o.j from docs p cross join lateral (select jsonb_agg(jsonb_build_object('x', p.d)) over () as j from other e where p.d = 'k' having true) o
