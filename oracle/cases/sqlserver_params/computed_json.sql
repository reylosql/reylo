select id, (select total * :rate + total as gross, total as net for json path, without_array_wrapper) as doc from orders
