select sum(x) as s, json_agg(x) as j from (select 1 as x limit 5) s
