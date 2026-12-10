select o.j from docs p cross join lateral (select jsonb_build_object('xs', jsonb_agg(z)) as j from srf2(p.d) s where z is not null) o
