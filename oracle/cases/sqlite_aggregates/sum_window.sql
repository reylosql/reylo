select sum(qty) over (order by id) as running, sum(qty) over (order by id rows between 1 following and 2 following) as ahead from lines
