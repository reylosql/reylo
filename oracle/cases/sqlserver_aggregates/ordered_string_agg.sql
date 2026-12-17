select customer_id, string_agg(status, ',') within group (order by id) as statuses from orders group by customer_id
