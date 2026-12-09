select (a, b) as r, count(*) from rt group by rollup (row (a, b))
