select (select max(name) as m from orders o for json path, without_array_wrapper) as doc from customers c
