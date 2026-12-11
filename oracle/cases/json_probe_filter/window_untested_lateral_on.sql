select o.j from docs p cross join lateral (select jsonb_agg(jsonb_build_object('x', p.d)) filter (where p.id > 0) over () as j, count(*) as c from other e join other f on f.a = p.d) o
