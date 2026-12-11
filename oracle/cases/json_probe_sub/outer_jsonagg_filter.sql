select p.id, (select jsonb_build_object('xs', jsonb_agg(p.d) filter (where p.d is not null)) from other e limit 1) as j from docs p group by p.id
