delete o output deleted.id, c.email from orders o join customers c on c.id = o.customer_id where o.status = :status
