select tier, sum(id) as s, array_agg(id) as a from customers group by rollup (tier)
