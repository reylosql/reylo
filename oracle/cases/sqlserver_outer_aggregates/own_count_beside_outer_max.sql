select (select count(*) as n, max(c.id) as m from orders o for json path, without_array_wrapper) as doc from customers c
