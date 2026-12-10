select p.id, (select jsonb_build_object('xs', jsonb_agg(p.a) filter (where p.a is not null)) from other e where e.id = 1) as j from docs p group by p.id
