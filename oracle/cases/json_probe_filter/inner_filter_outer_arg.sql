select p.id, (select jsonb_build_object('xs', jsonb_agg(p.d) filter (where e.a is not null)) from other e join other f on f.a = p.d) as j from docs p
