select (select jsonb_build_object('s', to_jsonb(s)) from (select f.* from other e left join other f on f.a = p.d) s limit 1) as j from docs p
