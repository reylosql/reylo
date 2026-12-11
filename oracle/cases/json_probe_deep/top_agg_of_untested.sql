select jsonb_agg(o.j) as js from docs p join other q on q.a = p.d cross join lateral (select jsonb_build_object('x', p.d) as j, count(*) as c from other e where e.id < 0) o
