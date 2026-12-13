select total, count(*) as n from orders group by total, () having count(*) > 0
