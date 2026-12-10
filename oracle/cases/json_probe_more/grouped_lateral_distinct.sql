select o.j from docs p cross join lateral (select jsonb_agg(distinct e.a) as j from other e group by e.b) o
