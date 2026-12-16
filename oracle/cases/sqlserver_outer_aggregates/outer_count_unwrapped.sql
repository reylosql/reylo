select c.id, (select count(c.id) as n from orders o where o.customer_id = c.id for json path, without_array_wrapper) as doc from customers c group by c.id
