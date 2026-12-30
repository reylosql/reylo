select coalesce(v, 0) as n, coalesce(u, 0) as k from unnest(array[1, 2]) as u (x) cross join unnest(array[1, 2]) as v (y) group by coalesce(y, 0), rollup (coalesce(x, 0))
