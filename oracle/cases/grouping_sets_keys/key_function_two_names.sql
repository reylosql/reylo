select coalesce(u, 0) as n, array[coalesce(u, 0)] as l, json_build_object('n', coalesce(u, 0)) as j from unnest(array[1, 2]) as u (x) group by rollup (coalesce(x, 0))
