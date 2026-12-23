select jsonb_build_object('a', x) as o from m group by rollup (jsonb_build_object('a', x))
