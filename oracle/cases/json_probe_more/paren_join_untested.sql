select o.j from docs p cross join lateral (select jsonb_build_object('x', p.d) as j, count(*) as c from other g cross join (other e join other f on f.a = p.d)) o
