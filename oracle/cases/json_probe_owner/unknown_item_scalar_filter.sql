select p.id, (select jsonb_agg(z) filter (where z is not null) from srf2(p.d) s) as j from docs p
