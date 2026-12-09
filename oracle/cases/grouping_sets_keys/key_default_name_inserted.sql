insert into t2 (v) select coalesce(b, 0) from g group by rollup (coalesce) returning v
