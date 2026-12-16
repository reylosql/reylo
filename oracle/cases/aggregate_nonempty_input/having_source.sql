select sum(x) as s from (select 1 as x from customers having count(*) > 0) s
