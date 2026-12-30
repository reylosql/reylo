insert into orders (customer_id, total) values (:customer_id, :total) returning id, placed_at
