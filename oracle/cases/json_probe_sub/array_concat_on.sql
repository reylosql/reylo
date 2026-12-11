select array_to_json(array(select jsonb_build_object('x', p.d || count(*)::text) from other e join other f on f.a = p.d)) as j from docs p
