with c as (select id, a from other) select (select jsonb_build_object('s', to_jsonb(s)) from other e limit 1) as j from docs p left join c s on s.a = p.d
