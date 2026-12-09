select row (a, b) as r, count(*) from rt group by a, b, rollup (row (a, b))
