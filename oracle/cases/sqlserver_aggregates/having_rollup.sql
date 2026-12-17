select customer_id, sum(total) as total from orders group by rollup (customer_id) having count(*) > 0
