select sum(1) as s, json_agg(1) as j from (select 1 as y from (values (1)) v (x) group by generate_series(1, 0)) s
