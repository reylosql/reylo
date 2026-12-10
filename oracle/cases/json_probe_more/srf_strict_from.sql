select o.j from docs p cross join lateral (select jsonb_build_object('x', p.n) as j, count(*) as c from other e cross join generate_series(1, p.n) g) o
