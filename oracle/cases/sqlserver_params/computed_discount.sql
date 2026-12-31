select id, isnull(total * (1 - :pct), total) as price from orders
