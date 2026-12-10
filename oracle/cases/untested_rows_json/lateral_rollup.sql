select o.j from docs p cross join lateral (select jsonb_build_object('x', p.d) as j, count(*) as c from other e where p.d = 'k' group by rollup (e.a)) o
