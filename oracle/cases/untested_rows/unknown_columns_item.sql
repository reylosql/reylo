select o.x, o.c from docs p cross join lateral (select lower(d) as x, count(*) as c from generate_series(1, 0) e where lower(d) = 'k') o
