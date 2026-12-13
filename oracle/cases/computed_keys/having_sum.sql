select sum(total) as n from orders having count(*) > 0
