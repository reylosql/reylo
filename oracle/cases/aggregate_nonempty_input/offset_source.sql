select sum(x) as s, json_agg(x) as j from (select 1 as x offset 1) s
