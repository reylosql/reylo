select g.a as x, count(*) from g group by rollup (a(g))
