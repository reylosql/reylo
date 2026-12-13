select (select count(*) from orders having true) as n from orders
