select count(*) as n from orders group by grouping sets ((), ()) having true
