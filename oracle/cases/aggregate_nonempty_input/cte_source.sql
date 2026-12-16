with v (x) as (values (1), (2)) select max(x) as m, json_agg(x) as j from v
