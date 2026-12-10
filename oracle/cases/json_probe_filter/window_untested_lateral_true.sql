select o.j from docs p cross join lateral (select jsonb_agg(jsonb_build_object('x', p.d)) filter (where true) over () as j, count(*) as c from other e where p.d = 'k') o
