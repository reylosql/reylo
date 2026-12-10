select (select jsonb_build_object('q', to_jsonb(q), 'n', count(*)) from other e) as j from docs p left join other q on q.a = p.d
