select jsonb_agg(o.j order by p.id) as js from docs p cross join lateral (select jsonb_build_object('x', p.d) as j, count(*) as c from other e where p.d = 'k') o
