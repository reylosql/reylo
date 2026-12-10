select o.j from docs p cross join lateral (select jsonb_build_object('xs', jsonb_agg(z) filter (where z is not null), 'y', p.d) as j from srf2(p.d) s join other f on f.a = p.d) o
