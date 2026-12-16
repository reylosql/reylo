select sum(1) as s, (regexp_matches('abc', '([0-9]+)'))[1] from (values (1)) v (x) group by rollup (regexp_matches)
