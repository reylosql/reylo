select c.id, (select count(c.id) from orders o where o.customer_id = c.id) as n from customers c group by c.id
