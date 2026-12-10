select p.id, (select jsonb_build_object('x', p.d || count(p.id)::text) from other e join other f on f.a = p.d limit 1) as j from docs p group by p.id
