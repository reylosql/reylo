insert into t (n, x) values (abs(:p), 1.5) returning coalesce(n, n) as n, json_array(n) as doc
