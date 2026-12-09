select aa(x), count(*) from g as x (i, aa) group by rollup (x.aa)
