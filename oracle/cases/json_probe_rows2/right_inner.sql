select (select jsonb_build_object('e', to_jsonb(e)) from other e right join other f on f.a = e.a and p.id > 0 limit 1) as j from docs p
