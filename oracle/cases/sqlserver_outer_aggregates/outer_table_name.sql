select (select max(orders.id) as m from orders o for json path, without_array_wrapper) as doc from orders
