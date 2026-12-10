select o.j from docs p cross join lateral (select jsonb_agg(jsonb_build_object('x', p.d)) filter (where p.d is not null) over () as j, count(*) as c from other e where p.d = 'k') o
