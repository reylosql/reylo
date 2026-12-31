select id, total * :rate as taxed, sum(total) over () as whole, cast(total * :rate as decimal(12, 2)) as rounded from orders
