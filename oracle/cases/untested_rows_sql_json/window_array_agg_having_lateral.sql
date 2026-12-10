select o.xs from docs p cross join lateral (select array_agg(p.d) over () as xs from other e where p.d = 'k' having true) o
