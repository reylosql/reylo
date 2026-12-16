select sum(x) as s, json_agg(x) as j from (select generate_series(1, 0) as x) s
