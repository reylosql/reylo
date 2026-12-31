select id, cast(total as decimal(18, 2)) * :rate + total as gross, sum(total * :rate) over () as every from orders
