select (select jsonb_build_object('q', to_jsonb(q), 'f', to_jsonb(f)) from other e left join other f on f.a = q.a limit 1) as j from docs p left join other q on q.a = p.d
