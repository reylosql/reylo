select (select jsonb_build_object('f', to_jsonb(f)) from other e left join other f on f.a = e.a limit 1) as j from docs p
