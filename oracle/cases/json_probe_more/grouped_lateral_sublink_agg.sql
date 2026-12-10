select o.j from docs p cross join lateral (select jsonb_build_object('xs', (select jsonb_agg(e.a))) as j from other e group by e.b, e.a) o
