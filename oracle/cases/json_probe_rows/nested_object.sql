select (select jsonb_build_object('q', jsonb_build_object('r', to_jsonb(q))) from other e limit 1) as j from docs p left join other q on q.a = p.d
