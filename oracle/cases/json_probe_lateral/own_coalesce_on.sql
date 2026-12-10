select o.j from docs p cross join lateral (select jsonb_build_object('x', coalesce(max(e.a), p.d)) as j from other e join other f on f.a = p.d) o
