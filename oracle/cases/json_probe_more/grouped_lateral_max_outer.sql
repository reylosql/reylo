select o.j from docs p cross join lateral (select jsonb_build_object('m', max(e.a)) as j from other e where e.a = p.d group by e.b) o
