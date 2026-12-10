select o.j from docs p cross join lateral (select distinct on (count(*)) jsonb_build_object('x', p.d) as j from other e join other f on f.a = p.d) o
