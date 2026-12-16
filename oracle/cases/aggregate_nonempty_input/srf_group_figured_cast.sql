select sum(1) as s, (regexp_matches('abc', '([0-9]+)'))[1]::int, nullif(generate_series(1, 0), 0)::bigint from (values (1)) v (x) group by rollup (regexp_matches, nullif)
