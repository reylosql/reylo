with recursive r (x) as (select 1 where false union all select x + 1 from r where x < 3) select sum(x) as s, json_agg(x) as j from r
