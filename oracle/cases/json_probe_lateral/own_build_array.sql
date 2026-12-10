select o.j from docs p cross join lateral (select jsonb_build_array(p.d || count(*)::text) as j from other e join other f on f.a = p.d) o
