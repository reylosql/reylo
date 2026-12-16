with v (x) as (select 1 where false) select (with v (x) as (values (1)) select max(x) from v) as inner_m, (select max(x) from v) as outer_m
