select jsonb_build_object('rows', jsonb_agg(o.j)) as j from docs p cross join lateral (select jsonb_build_object('x', p.d) as j, count(*) as c from other e join other f on f.a = p.d) o
