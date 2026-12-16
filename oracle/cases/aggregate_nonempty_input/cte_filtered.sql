with v (x) as (select 1 where :keep::bool) select sum(x) as s from v
