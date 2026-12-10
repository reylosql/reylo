select jsonb_agg(jsonb_build_object('a', e.a)) as j, count(*) as c from other e join docs p on p.a = e.a
