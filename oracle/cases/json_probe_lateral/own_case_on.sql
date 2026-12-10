select o.j from docs p cross join lateral (select jsonb_build_object('x', case when count(*) >= 0 then p.d end) as j from other e join other f on f.a = p.d) o
