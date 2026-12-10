select o.j from docs p cross join lateral (select jsonb_build_object('x', p.d, 'b', count(*) in (select 1)) as j from other e join other f on f.a = p.d) o
