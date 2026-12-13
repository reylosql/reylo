select count(*) as n from orders group by () having true order by generate_series(1, 2)
