select (select jsonb_build_object('qs', jsonb_agg(to_jsonb(q)) filter (where p.id > 0)) from other e limit 1) as j from docs p left join other q on q.a = p.d
