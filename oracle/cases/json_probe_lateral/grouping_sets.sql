select o.j from docs p cross join lateral (select jsonb_build_object('x', p.d) as j from other e join other f on f.a = p.d group by grouping sets ((e.a), ())) o
