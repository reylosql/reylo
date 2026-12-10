select jsonb_agg(o.j) filter (where p.d is not null) as js from docs p cross join lateral (select jsonb_build_object('x', p.d) as j, count(*) as c from other e) o
