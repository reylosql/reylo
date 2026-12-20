select max(qty) filter (where qty > 1) as top from lines group by order_id
