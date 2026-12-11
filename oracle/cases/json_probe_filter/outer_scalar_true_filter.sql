select (select jsonb_build_object('xs', jsonb_agg(p.a) filter (where true)) from other e join other f on f.a = 'k' where e.id = 1) as j from docs p
