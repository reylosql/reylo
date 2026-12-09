select upper(s), count(*) from g group by s, rollup (upper)
