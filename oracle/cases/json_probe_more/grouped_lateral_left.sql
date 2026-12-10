select o.j from docs p left join lateral (select jsonb_agg(e.a) as j from other e where e.a = p.d group by e.b) o on true
