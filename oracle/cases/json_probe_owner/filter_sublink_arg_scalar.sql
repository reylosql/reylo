select p.id, (select jsonb_agg((select jsonb_build_object('a', e.a, 'd', p.d))) filter (where e.a is not null) from other e) as j from docs p
