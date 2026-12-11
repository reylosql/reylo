select jsonb_agg(o.j) filter (where p.id > 0) as js from docs p join other q on q.a = p.d cross join lateral (select jsonb_build_object('x', p.d, 'y', q.a) as j, count(*) as c from other e) o
