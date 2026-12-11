select array_to_json(array(select jsonb_build_object('q', to_jsonb(q)) from other e)) as j from docs p left join other q on q.a = p.d
