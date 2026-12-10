select o.xs from docs p cross join lateral (select array[p.d] as xs, count(*) as c from other e where p.d = 'k') o
