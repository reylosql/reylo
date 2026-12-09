select pg_catalog.lower(s) as l from g group by rollup (lower(s))
