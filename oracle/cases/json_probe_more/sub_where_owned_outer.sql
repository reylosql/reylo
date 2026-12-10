select p.id, (select jsonb_build_object('v', p.d) from other e where count(p.id) > 0 limit 1) as j from docs p group by p.id
