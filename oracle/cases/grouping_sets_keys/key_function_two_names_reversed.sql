select coalesce(day, 0) as n, coalesce(d.day, 0) as m from generate_series(1, 2) as d (day) group by rollup (coalesce(d, 0))
