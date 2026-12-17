select sum(x) as s from (select 1 as x fetch first 0 rows only) s
