-- The HAVING counts the outer query's rows, so the subquery's own total is over none for an event no order names.
select e.id, (select sum(o.total) as total from orders o where o.customer_id = e.id having count(e.id) > 0 for json path, without_array_wrapper) as doc from events e group by e.id
