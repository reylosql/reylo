select o.j from docs p cross join lateral (select jsonb_build_object('x', p.j) as j, count(*) as c from other e cross join lateral jsonb_each(p.j) x) o
