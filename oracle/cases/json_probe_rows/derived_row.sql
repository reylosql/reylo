select (select jsonb_build_object('s', to_jsonb(s)) from other e limit 1) as j from docs p left join (select id, a from other) s on s.a = p.d
