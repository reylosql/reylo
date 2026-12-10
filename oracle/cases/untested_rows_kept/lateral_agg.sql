select o.xs from docs p cross join lateral (select array_agg(e.a) as xs from other e where e.a is not null and p.d = 'k') o
