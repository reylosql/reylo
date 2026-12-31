select id, (select cast(total as decimal(18, 2)) * :rate + total as gross, total as net for json path, without_array_wrapper) as doc from orders
