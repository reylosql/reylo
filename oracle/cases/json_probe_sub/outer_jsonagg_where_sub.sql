select (select jsonb_build_object('xs', jsonb_agg(p.d)) from other e where e.a is not null) as j from docs p where p.d is not null
