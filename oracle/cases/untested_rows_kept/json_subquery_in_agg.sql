select jsonb_agg((select jsonb_build_object('a', e.a))) as j from docs p join other e on e.a = p.a
