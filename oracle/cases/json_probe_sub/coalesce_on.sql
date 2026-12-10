select (select jsonb_build_object('x', coalesce(max(e.a), p.d)) from other e join other f on f.a = p.d) as j from docs p
