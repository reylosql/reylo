select o.j from docs p cross join lateral (select jsonb_build_object('x', p.d) as j, count(*) as c from other e join (select p.d as a) z using (a)) o
