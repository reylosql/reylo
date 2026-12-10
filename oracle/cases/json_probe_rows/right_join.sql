select (select jsonb_build_object('p', to_jsonb(p)) from other e limit 1) as j from docs p right join other q on q.a = p.d
