select c.id, (select count(amount) from orders where customer_id = c.id) as n from customers c
