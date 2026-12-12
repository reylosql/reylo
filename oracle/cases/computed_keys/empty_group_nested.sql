select n from (select count(*) as n from orders group by () having false) s
