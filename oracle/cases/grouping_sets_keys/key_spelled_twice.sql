select a::bigint as x from g group by rollup (a::int8)
