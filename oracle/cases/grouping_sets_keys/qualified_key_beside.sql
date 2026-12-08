select g.id, count(*) as n from g group by g.id, rollup (g.a)
