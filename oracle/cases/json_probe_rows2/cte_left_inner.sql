with c as (select f.* from other e left join other f on f.a = e.a) select (select jsonb_build_object('c', to_jsonb(c)) from c limit 1) as j from docs p
