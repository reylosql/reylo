select jsonb_agg(x) over (order by id rows between 1 following and 2 following) as o from m
