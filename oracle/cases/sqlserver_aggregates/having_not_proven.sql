select sum(total) as a from orders having count(*) >= 0 or 1 = 1
