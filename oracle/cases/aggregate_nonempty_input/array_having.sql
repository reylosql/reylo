select c.id, array(select max(o.id) from orders o where o.customer_id = c.id having count(*) > 0) as m from customers c
