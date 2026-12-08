select a, count(*) from rt group by row (a, b), rollup (a)
