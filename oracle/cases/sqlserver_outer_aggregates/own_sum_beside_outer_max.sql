select (select sum(amount) as s, max(c.id) as m from orders o for json path, without_array_wrapper) as doc from customers c
