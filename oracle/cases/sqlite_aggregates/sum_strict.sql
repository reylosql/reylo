select order_id, sum(qty) as total, avg(qty) as mean, sum(id) as ids from lines group by order_id
