select jsonb_agg(x) over (order by id rows between current row and 1 following) as o from m
