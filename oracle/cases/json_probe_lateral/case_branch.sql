select o.j from docs p cross join lateral (select case when count(*) >= 0 then jsonb_build_object('x', p.d) end as j from other e join other f on f.a = p.d) o
