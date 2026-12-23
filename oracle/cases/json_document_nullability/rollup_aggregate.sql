select jsonb_agg(x) as o from m group by rollup (y)
