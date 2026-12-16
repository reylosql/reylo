select tier, sum(id) as s, array_agg(id) as ids from customers group by rollup (tier) having count(*) > 0
