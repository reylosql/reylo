select o.j from docs p cross join lateral (select jsonb_agg(e.a) filter (where e.a is not null) as j from other e group by e.b) o
