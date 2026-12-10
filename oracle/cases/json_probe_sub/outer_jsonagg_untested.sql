select p.id, (select jsonb_build_object('xs', jsonb_agg(p.d), 'n', count(*)) from other e join other f on f.a = p.d) as j from docs p group by p.id
