select o.j from docs p cross join lateral (select jsonb_build_object('x', p.d) as j, rank() over w as r from other e join other f on f.a = p.d window w as (order by count(*))) o
